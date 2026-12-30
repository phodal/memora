"""Build allowlisted release archives. Never collect a checkout or a home directory."""
import hashlib
import json
from pathlib import Path
import platform
import plistlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

VERSION = json.loads(Path("npm/package.json").read_text())["version"]
SYSTEMS = ("darwin", "win32", "linux")
TARGETS = [f"{system}-{arch}" for system in SYSTEMS for arch in ("arm64", "x64")]
DIST = Path("dist")


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def check_notices():
    license_text = Path("LICENSE").read_text(encoding="utf-8")
    for resource in ("crates/code/data/software-terms.tsv", "crates/code/data/query-grammar.tsv", "crates/code/data/function-words.txt",
                     "crates/code/data/finite-verbs.txt", "crates/runtime/data/task-roles.tsv"):
        check(Path(resource).is_file() and resource in license_text, f"Missing notice for {resource}")
    check("https://creativecommons.org/licenses/by-sa/4.0/" in license_text,
          "Missing CC BY-SA notice")
    check(Path("crates/code/data/ECDICT-LICENSE").read_text(encoding="utf-8").strip() in license_text,
          "Missing ECDICT license")


def name(target):
    return "memora.exe" if target.startswith("win32") else "memora"


def archive(target):
    suffix = "zip" if target.startswith("win32") else "tar.gz"
    return f"memora-{VERSION}-{target}.{suffix}"


def smoke(binary):
    result = subprocess.check_output([str(binary), "--version"], text=True).strip()
    check(result.split()[-1] == VERSION, f"Wrong version: {result}")


def cli(target):
    binary = Path("target/release") / name(target)
    smoke(binary)
    with tempfile.TemporaryDirectory() as folder:
        project = Path(folder) / "demo"
        project.mkdir()
        (project / "AGENTS.md").write_text("Run tests before shipping.\n")
        cmd = [str(binary), "--home", folder, "--project", str(project)]
        subprocess.run([*cmd, "scan"], check=True)
        sources = json.loads(subprocess.check_output([*cmd, "search", "shipping"]))
        check(len(sources) == 1 and sources[0]["state"] == "source", "Synthetic scan failed")
        check(not json.loads(subprocess.check_output([*cmd, "inbox"])), "Unexpected scan proposal")
        subprocess.check_output([*cmd, "propose-source", str(sources[0]["id"])])
        check(len(json.loads(subprocess.check_output([*cmd, "inbox"]))) == 1,
              "Synthetic proposal failed")
    output = DIST / archive(target)
    if output.suffix == ".zip":
        with zipfile.ZipFile(output, "x", zipfile.ZIP_DEFLATED) as z:
            z.write(binary, binary.name)
            z.write("LICENSE")
    else:
        with tarfile.open(output, "x:gz") as tar:
            tar.add(binary, arcname=binary.name, recursive=False)
            tar.add("LICENSE", recursive=False)


def desktop(target):
    with tempfile.TemporaryDirectory() as folder:
        app = Path(folder) / "Memora.app"
        contents = app / "Contents"
        exe = contents / "MacOS/Memora"
        exe.parent.mkdir(parents=True)
        icon = contents / "Resources/Memora.icns"
        icon.parent.mkdir()
        shutil.copy2("desktop/target/release/memora-desktop", exe)
        smoke(exe)
        icons = Path(folder) / "Memora.iconset"
        icons.mkdir()
        for size in [16, 32, 128, 256, 512]:
            for scale in (1, 2):
                px = str(size * scale)
                suffix = "@2x" if scale == 2 else ""
                png = icons / f"icon_{size}x{size}{suffix}.png"
                subprocess.run(["sips", "-s", "format", "png", "-z", px, px,
                                "web/memora.svg", "--out", str(png)], check=True)
        subprocess.run(["iconutil", "-c", "icns", str(icons), "-o", str(icon)], check=True)
        info = dict(CFBundleName="Memora", CFBundleExecutable="Memora",
                    CFBundleIdentifier="com.phodal.memora", CFBundlePackageType="APPL",
                    CFBundleVersion=VERSION, CFBundleShortVersionString=VERSION,
                    CFBundleIconFile="Memora.icns", NSHighResolutionCapable=True)
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
        shutil.copyfile("LICENSE", contents / "Resources/LICENSE")
        subprocess.run(["codesign", "--force", "--sign", "-", str(app)], check=True)
        subprocess.run(["codesign", "--verify", "--strict", str(app)], check=True)
        subprocess.run([sys.executable, "scripts/check_mcp.py", "target/release/memora", str(exe)],
                       check=True, timeout=90)
        with zipfile.ZipFile(DIST / f"Memora-{VERSION}-{target}.zip", "x", zipfile.ZIP_DEFLATED) as z:
            for entry in ["MacOS/Memora", "Info.plist", "Resources/Memora.icns",
                          "Resources/LICENSE", "_CodeSignature/CodeResources"]:
                z.write(contents / entry, f"Memora.app/Contents/{entry}")


def assemble():
    # Only release-run artifacts are inputs. Read exact paths without extracting trees.
    expected = {archive(t) for t in TARGETS}
    expected.update(f"Memora-{VERSION}-{t}.zip" for t in TARGETS if t.startswith("darwin"))
    check({p.name for p in DIST.iterdir()} == expected, "Unexpected release files")
    notices = Path("LICENSE").read_text(encoding="utf-8").encode()
    for path in DIST.glob("Memora-*.zip"):
        with zipfile.ZipFile(path) as z:
            check(z.read("Memora.app/Contents/Resources/LICENSE").replace(b"\r\n", b"\n") == notices, "Incorrect desktop notices")
    for t in TARGETS:
        path = DIST / archive(t)
        names = {name(t), "LICENSE"}
        if path.suffix == ".zip":
            with zipfile.ZipFile(path) as z:
                check(len(z.namelist()) == 2 and set(z.namelist()) == names, "Unexpected ZIP contents")
                check(z.read("LICENSE").replace(b"\r\n", b"\n") == notices, "Incorrect ZIP notices")
                data = z.read(name(t))
        else:
            with tarfile.open(path) as tar:
                check(len(tar.getnames()) == 2 and set(tar.getnames()) == names, "Unexpected tar contents")
                check(tar.extractfile("LICENSE").read().replace(b"\r\n", b"\n") == notices, "Incorrect tar notices")
                data = tar.extractfile(name(t)).read()
        binary = Path("npm/vendor") / t / name(t)
        binary.parent.mkdir(parents=True, exist_ok=True)
        binary.write_bytes(data)
        binary.chmod(0o755)
    shutil.copyfile("LICENSE", "npm/LICENSE")
    subprocess.run(["npm", "pack", "--ignore-scripts", "--pack-destination", "../dist"],
                   cwd="npm", check=True)
    package = DIST / f"phodal-memora-{VERSION}.tgz"
    allowed = {"package/" + p for p in ("package.json", "memora.cjs", "README.md", "LICENSE")}
    allowed.update(f"package/vendor/{t}/{name(t)}" for t in TARGETS)
    with tarfile.open(package) as tar:
        check(set(tar.getnames()) == allowed and len(tar.getnames()) == len(allowed),
              "Unexpected npm contents")
        check(tar.extractfile("package/LICENSE").read().replace(b"\r\n", b"\n") == notices, "Incorrect npm notices")
        for t in TARGETS:
            entry = tar.getmember(f"package/vendor/{t}/{name(t)}")
            check(entry.isfile() and entry.mode & 0o111, "Missing executable mode")
    with tempfile.TemporaryDirectory() as folder:
        subprocess.run(["npm", "install", "--ignore-scripts", "--offline", "--no-audit", "--no-fund",
                        "--prefix", folder, str(package.resolve())], check=True)
        smoke(Path(folder) / "node_modules/.bin/memora")
    lines = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.name}\n" for p in sorted(DIST.iterdir())]
    (DIST / "SHA256SUMS").write_text("".join(lines))


if __name__ == "__main__":
    check(re.fullmatch(r"\d+\.\d+\.\d+", VERSION), "Expected a stable version")
    check_notices()
    if sys.argv[1] == "check-notices":
        sys.exit(0)
    DIST.mkdir(exist_ok=True)
    action = sys.argv[1]
    if action == "assemble":
        assemble()
    else:
        arch = {"aarch64": "arm64", "arm64": "arm64", "amd64": "x64", "x86_64": "x64"}
        target = f"{sys.platform}-{arch[platform.machine().lower()]}"
        check(sys.argv[2] == target and target in TARGETS, "Wrong runner architecture")
        if action == "cli":
            cli(target)
        elif action == "desktop" and sys.platform == "darwin":
            desktop(target)
        else:
            raise SystemExit("Unknown build")
