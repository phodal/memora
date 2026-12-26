mod native;
mod studio;
mod update;
use anyhow::Result;
use clap::Parser;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    component::{
        Selectable, TitleBar,
        button::{Button, ButtonVariants},
        h_flex, v_flex,
    },
    *,
};
use memora::web::Workbench;
use memora_runtime::MemoraService;
use serde_json::Value;
use std::path::PathBuf;
use studio::{Studio, StudioEvent};

#[derive(Parser)]
#[command(version)]
struct Args {
    #[arg(long)]
    project: Option<PathBuf>,
    #[arg(long)]
    home: Option<PathBuf>,
    #[arg(long)]
    db: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Mode>,
}

#[derive(clap::Subcommand)]
enum Mode {
    /// Serve the selected project over stdio without opening a window.
    Mcp {
        #[arg(long, default_value = "mcp")]
        agent: String,
        /// Provider-native session ID for implicit handoff references.
        #[arg(long)]
        session: Option<String>,
        #[command(flatten)]
        tools: memora::mcp::ToolOptions,
        /// Allow this client to search source excerpts in the selected Git project.
        #[arg(long)]
        code: bool,
    },
}

struct Desktop {
    studio: Entity<Studio>,
    tab: usize,
    scope: i64,
    panel_scope: i64,
    project_label: String,
    dark: bool,
    dock_open: bool,
    dock: Option<Entity<native::Dock>>,
    pending_ask: Option<i64>,
    pending_folder: bool,
    pending_propose: Option<Value>,
    propose_queued: bool,
    db: PathBuf,
    logo: std::sync::Arc<Image>,
    url: String,
}

impl Desktop {
    fn set_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = cx.new(|cx| {
            native::Dock::new(self.db.clone(), self.scope, &self.project_label, window, cx)
        });
        cx.subscribe(
            &dock,
            |this, _, action: &native::Navigation, cx| match action {
                native::Navigation::Close => {
                    this.dock_open = false;
                    cx.notify()
                }
                native::Navigation::Inspect(id) => {
                    if this.studio.read(cx).dock_width > 590. {
                        this.dock_open = false;
                    }
                    this.studio.update(cx, |studio, cx| studio.inspect(*id, cx));
                }
                native::Navigation::Folder => {
                    this.pending_folder = true;
                    cx.notify();
                }
                native::Navigation::Propose(value) => {
                    this.pending_propose = Some(value.clone());
                    cx.notify();
                }
            },
        )
        .detach();
        self.dock = Some(dock);
        self.panel_scope = self.scope;
        if let Some(id) = self.pending_ask.take() {
            self.dock_open = true;
            if let Some(dock) = &self.dock {
                dock.update(cx, |dock, cx| dock.attach(id, cx));
            }
        }
    }
}

impl Render for Desktop {
    fn render(&mut self, win: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(win.bounds().size.width);
        let compact = self.dock_open && width < 860.;
        let dock_width = if compact {
            width
        } else if self.dock_open {
            (width * 0.39).clamp(390., 590.)
        } else {
            0.
        };
        if self.studio.read(cx).dock_width != dock_width {
            self.studio.update(cx, |s, cx| {
                s.dock_width = dock_width;
                cx.notify();
            });
        }
        if self.panel_scope != self.scope {
            let scope = self.scope;
            self.dock = None;
            self.panel_scope = scope;
            cx.defer_in(win, move |this, window, cx| {
                if this.scope == scope {
                    this.panel_scope = i64::MIN;
                    this.set_panel(window, cx);
                    cx.notify();
                }
            });
        }
        if self.pending_folder {
            self.pending_folder = false;
            cx.defer_in(win, |this, window, cx| {
                this.studio
                    .update(cx, |studio, cx| studio.pick_folder(window, cx));
            });
        }
        if self.pending_propose.is_some() && !self.propose_queued {
            self.propose_queued = true;
            cx.defer_in(win, |this, window, cx| {
                this.propose_queued = false;
                if let Some(value) = this.pending_propose.take() {
                    this.studio
                        .update(cx, |studio, cx| studio.propose(value, window, cx));
                }
            });
        }
        let url = self.url.clone();
        let global = self.scope == 0;
        let tabs = ["项目记忆", "资料库", "代码图谱"]
            .into_iter()
            .enumerate()
            .map(|(index, label)| {
                Button::new(("tab", index))
                    .ghost()
                    .rounded(px(studio::Radius::CAPSULE))
                    .selected(index == self.tab)
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if compact {
                            this.dock_open = false;
                        }
                        this.studio.update(cx, |studio, cx| match index {
                            1 => studio.show_inbox(cx),
                            2 => studio.show_graph(window, cx),
                            _ => studio.show_brief(cx),
                        });
                    }))
            });
        let dark = self.dark;
        let glass = studio::Glass { dark };
        let tools = h_flex()
            .gap_1()
            .justify_end()
            .flex_1()
            .child(
                studio::toolbar_button("open-folder", glass, cx)
                    .icon(studio::stroke_icon("folder"))
                    .label("打开文件夹")
                    .tooltip("打开文件夹  ⌘O")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.studio
                            .update(cx, |studio, cx| studio.pick_folder(window, cx));
                    })),
            )
            .child(
                studio::toolbar_button("dock", glass, cx)
                    .selected(self.dock_open)
                    .icon(studio::stroke_icon("panel"))
                    .label("对话")
                    .tooltip("对话侧栏  ⌘J")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dock_open = !this.dock_open;
                        cx.notify()
                    })),
            )
            .child(
                studio::toolbar_button("settings", glass, cx)
                    .icon(studio::stroke_icon("settings"))
                    .tooltip("本地模型与更新")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.studio
                            .update(cx, |studio, cx| studio.open_settings(cx));
                    })),
            )
            .child(
                studio::toolbar_button("theme", glass, cx)
                    .icon(studio::stroke_icon(if dark { "sun" } else { "moon" }))
                    .tooltip("切换明暗外观")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.studio.update(cx, |studio, cx| studio.toggle_theme(cx));
                    })),
            )
            .child(
                studio::toolbar_button("browser", glass, cx)
                    .icon(studio::stroke_icon("external"))
                    .tooltip("在浏览器打开")
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        let label = self.project_label.clone();
        v_flex()
            .relative()
            .size_full()
            .bg(glass.canvas())
            .child(studio::lights(dark))
            .child(
                TitleBar::new()
                    .h(px(60.))
                    .pl(px(if win.is_fullscreen() { 12. } else { 88. }))
                    .pr_4()
                    .bg(glass.bar())
                    .border_b(px(1.))
                    .border_color(glass.bar_line())
                    .child(
                        h_flex()
                            .flex_1()
                            .gap_2()
                            .child(img(self.logo.clone()).size(px(34.)))
                            .when(global, |row| {
                                row.child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Memora"),
                                )
                            })
                            .when(!global, |row| {
                                row.child(
                                    studio::toolbar_button("home", glass, cx)
                                        .label(format!("‹  {}", short_label(&label)))
                                        .tooltip("返回全部项目")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.studio.update(cx, |studio, cx| studio.go_home(cx));
                                        })),
                                )
                            }),
                    )
                    .when(!global, |bar| {
                        bar.child(
                            h_flex()
                                .p_1()
                                .rounded_full()
                                .gap_1()
                                .border_1()
                                .border_color(glass.track_line())
                                .bg(glass.track())
                                .children(tabs),
                        )
                    })
                    .child(tools),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!compact, |row| {
                        row.child(div().flex_1().min_w_0().h_full().child(self.studio.clone()))
                    })
                    .when(self.dock_open, |row| {
                        row.when_some(self.dock.clone(), |row, dock| {
                            row.child(
                                div()
                                    .w(px(dock_width))
                                    .h_full()
                                    .min_h_0()
                                    .pt(px(16.))
                                    .pr(px(16.))
                                    .pb(px(24.))
                                    .child(
                                        div()
                                            .relative()
                                            .size_full()
                                            .rounded(px(studio::Radius::PANE))
                                            .overflow_hidden()
                                            .child(studio::glass_fill(
                                                studio::Radius::PANE,
                                                true,
                                                glass.dark,
                                            ))
                                            .child(dock),
                                    ),
                            )
                        })
                    }),
            )
    }
}

fn short_label(label: &str) -> String {
    let count = label.chars().count();
    if count > 17 {
        format!("…{}", label.chars().skip(count - 16).collect::<String>())
    } else {
        label.to_string()
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let home = args
        .home
        .or_else(std::env::home_dir)
        .ok_or_else(|| anyhow::anyhow!("no home"))?;
    let db = match args.db {
        Some(path) => path,
        None => memora::default_database(&home)?,
    };
    if let Some(Mode::Mcp {
        agent,
        code,
        session,
        tools,
    }) = args.command
    {
        let project = args
            .project
            .ok_or_else(|| anyhow::anyhow!("MCP requires --project"))?;
        return memora::mcp::serve_with_catalog(
            MemoraService::open(db, project)?,
            agent,
            code,
            session,
            tools,
        );
    }
    let updater = std::sync::Arc::new(std::sync::Mutex::new(update::Updater::new(&home)));
    // Native UI talks to this handle in-process. The HTTP adapter shares it so
    // "open in browser" still has a loopback URL for the same workbench.
    let host = MemoraService::open_workbench(db.clone(), home, args.project)?;
    let app = Workbench::share(host.clone(), 0)?;
    let models = app.models.clone();
    let url = app.url();
    std::thread::spawn(move || app.run());
    gpui_kit::application()
        .with_assets(pero_chat_ui::assets::UiAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_graph::init(cx);
            let system_dark = matches!(
                cx.window_appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            );
            native::appearance(system_dark, cx);
            gpui_kit::component::set_locale("zh-CN");
            let cleanup = models.clone();
            cx.on_app_quit(move |_| {
                cleanup.lock().unwrap().stop_all();
                async {}
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let opts = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(14.), px(23.))),
                    ..TitleBar::title_bar_options()
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1240.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(720.), px(540.))),
                window_background: WindowBackgroundAppearance::Blurred,
                ..TitleBar::window_options()
            };
            let updater = updater.clone();
            let models = models.clone();
            gpui_kit::open_window(opts, cx, move |win, cx| {
                win.set_window_title("Memora");
                let dark = matches!(
                    win.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                );
                native::appearance(dark, cx);
                let host = host.clone();
                let (sender, events) = async_channel::unbounded::<String>();
                let notify = sender.clone();
                update::Updater::request(&updater, "auto", &notify);
                let updates = sender.clone();
                let updater = updater.clone();
                cx.new(|cx| {
                    let studio = cx.new(|cx| Studio::new(host, models, dark, win, cx));
                    cx.subscribe(
                        &studio,
                        move |this: &mut Desktop, _, event: &StudioEvent, cx| {
                            match event {
                                StudioEvent::Scope { id, label } => {
                                    if this.scope != *id {
                                        this.pending_ask = None;
                                        this.pending_propose = None;
                                        this.dock_open = false;
                                        this.dock = None;
                                        this.panel_scope = i64::MIN;
                                    }
                                    this.scope = *id;
                                    this.project_label = label.clone();
                                    if *id == 0 {
                                        this.tab = 0;
                                    }
                                }
                                StudioEvent::Page(index) => this.tab = *index,
                                StudioEvent::Theme(dark) => {
                                    this.dark = *dark;
                                    native::appearance(*dark, cx);
                                }
                                StudioEvent::Ask(id) => {
                                    this.dock_open = true;
                                    if let Some(dock) = &this.dock {
                                        let id = *id;
                                        dock.update(cx, |dock, cx| dock.attach(id, cx));
                                    } else {
                                        this.pending_ask = Some(*id);
                                    }
                                }
                                StudioEvent::ToggleDock => this.dock_open = !this.dock_open,
                                StudioEvent::Updates(action) => {
                                    let _ = updates.try_send(format!("updates:{action}"));
                                }
                            }
                            cx.notify();
                        },
                    )
                    .detach();
                    cx.spawn_in(win, async move |this, cx| {
                        while let Ok(msg) = events.recv().await {
                            let Some(action) = msg.strip_prefix("updates:") else {
                                continue;
                            };
                            update::Updater::request(&updater, action, &notify);
                            let state = updater.lock().unwrap();
                            if state.restart {
                                let _ = cx.update(|_, cx| cx.quit());
                                break;
                            }
                            let value = state.state();
                            drop(state);
                            let _ = this.update(cx, |this: &mut Desktop, cx| {
                                this.studio
                                    .update(cx, |studio, cx| studio.set_update(value, cx));
                            });
                        }
                    })
                    .detach();
                    studio.update(cx, |studio, cx| studio.boot(cx));
                    Desktop {
                        studio,
                        url,
                        tab: 0,
                        scope: 0,
                        panel_scope: i64::MIN,
                        project_label: String::new(),
                        dark,
                        dock_open: false,
                        dock: None,
                        pending_ask: None,
                        pending_folder: false,
                        pending_propose: None,
                        propose_queued: false,
                        db,
                        logo: std::sync::Arc::new(Image::from_bytes(
                            ImageFormat::Svg,
                            include_bytes!("../../web/memora.svg").to_vec(),
                        )),
                    }
                })
            })
            .expect("Memora window");
            cx.activate(true);
        });
    Ok(())
}
