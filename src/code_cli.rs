use super::*;

#[derive(Clone, Copy, clap::ValueEnum)]
pub(super) enum SnapshotFormat {
    Ndjson,
    #[value(name = "compact-ndjson")]
    CompactNdjson,
    Scip,
}

#[derive(clap::Args)]
pub(super) struct SnapshotQueryArgs {
    /// Compact NDJSON snapshot to read.
    #[arg(long)]
    input: PathBuf,
    /// Exact stable ID, unqualified name, or qualified name.
    #[arg(long, required_unless_present = "from", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    symbol: Option<String>,
    /// Stable ID whose outgoing relations should be returned.
    #[arg(long, value_parser = clap::builder::NonEmptyStringValueParser::new())]
    from: Option<String>,
    /// Restrict outgoing relations to this type.
    #[arg(long, requires = "from", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    relation: Option<String>,
    /// Output format.
    #[arg(long = "format", value_parser = ["ndjson"], default_value = "ndjson")]
    _format: String,
}

#[derive(clap::Args)]
pub(super) struct GraphSourceArgs {
    /// Read a committed Git revision instead of the working tree.
    #[arg(long)]
    head: Option<String>,
    /// Exclude paths using a rule file. Relative paths resolve from the project.
    #[arg(long = "ignore-file")]
    ignore_files: Vec<PathBuf>,
    /// Re-include paths using a rule file. Relative paths resolve from the project.
    #[arg(long = "include-file")]
    include_files: Vec<PathBuf>,
}

impl GraphSourceArgs {
    fn navigation_rules(&self, project: &str) -> Result<memora::code::RevisionPathRules> {
        anyhow::ensure!(
            self.head.is_some() || (self.ignore_files.is_empty() && self.include_files.is_empty()),
            "--ignore-file and --include-file require --head for graph navigation"
        );
        self.rules(project)
    }

    fn rules(&self, project: &str) -> Result<memora::code::RevisionPathRules> {
        memora::code::RevisionPathRules::from_files(
            std::path::Path::new(project),
            &self.ignore_files,
            &self.include_files,
        )
    }
}

#[derive(Subcommand)]
pub(super) enum CodeGraph {
    /// Install project instructions for agents using Memora Graph.
    Setup(agent_guide::GuideArgs),
    /// Preview the Memora Graph agent instructions.
    AgentGuide(agent_guide::GuideArgs),
    /// Look up a definition by name.
    Def {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Explain a symbol with its callers and callees.
    Explain {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// List callers or callees of one symbol.
    Neighbors {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value = "CALLS")]
        relation: String,
        #[arg(long, default_value = "both")]
        direction: String,
        #[arg(long, default_value_t = 1)]
        depth: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Blast radius for changing one symbol.
    Impact {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Analyze directory communities, hubs and dependency cycles in a committed revision.
    Architecture {
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, default_value_t = 1.0)]
        resolution: f64,
        #[arg(long, default_value_t = 0.5)]
        ambiguous_scale: f64,
        #[arg(long)]
        exclude_hubs_percentile: Option<f64>,
        #[arg(long, value_parser = ["json", "summary", "markdown"], default_value = "json")]
        format: String,
        /// Export the architecture Wiki to a versioned subdirectory here.
        #[arg(long, value_name = "DIRECTORY")]
        wiki: Option<PathBuf>,
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Find a directed or explicitly undirected relation path in a committed revision.
    Path {
        from: String,
        to: String,
        #[arg(long)]
        from_file: Option<String>,
        #[arg(long)]
        to_file: Option<String>,
        #[arg(long, default_value = "CALLS")]
        relation: String,
        #[arg(long)]
        undirected: bool,
        #[arg(long, default_value_t = 12)]
        max_hops: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// List the declarations in one committed source file.
    Outline {
        file: String,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Show resolved caller sites and possible unresolved AST call sites.
    Callers {
        symbol: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[command(flatten)]
        revision: GraphSourceArgs,
    },
    /// Compare two or more locally available PR/branch heads against the same base.
    PrOverlap {
        #[arg(long)]
        base: String,
        #[arg(long = "head", required = true, num_args = 1)]
        heads: Vec<String>,
    },
    /// Entity-level semantic diff for a commit against its first parent.
    Commit { rev: String },
    /// Entity-level semantic diff between two refs.
    Diff {
        #[arg(long)]
        base: String,
        #[arg(long)]
        head: String,
    },
    /// Export a working-tree or committed graph snapshot.
    Snapshot {
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        #[arg(long, value_enum, default_value = "ndjson")]
        format: SnapshotFormat,
        /// Write the artifact to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Query a saved compact snapshot.
    SnapshotQuery(SnapshotQueryArgs),
    /// Export symbol records as NDJSON.
    Symbols {
        #[arg(long)]
        file: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        /// Write the records to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Export relation records as NDJSON.
    Edges {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        relation: Option<String>,
        #[command(flatten)]
        revision: GraphSourceArgs,
        #[arg(long, value_enum, default_value = "full")]
        profile: ProfileArg,
        /// Write the records to this file instead of stdout.
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Report working-tree index coverage.
    Health,
    /// Report supported languages, relations, and graph features.
    Capabilities,
    /// Chronological semantic history for one symbol.
    History { symbol: String },
}

pub(super) fn write_graph_artifact<T>(
    destination: Option<&Path>,
    write: impl FnOnce(&mut dyn Write) -> Result<T>,
) -> Result<T> {
    let Some(path) = destination else {
        let mut output = BufWriter::new(io::stdout().lock());
        let result = write(&mut output)?;
        output.flush()?;
        return Ok(result);
    };

    let save = || -> Result<T> {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => ensure!(
                metadata.is_file(),
                "destination must be a regular file and cannot be a symbolic link"
            ),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
        let directory = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut file = tempfile::Builder::new()
            .prefix(".memora-export-")
            .tempfile_in(directory)?;
        let result = {
            let mut output = BufWriter::new(file.as_file_mut());
            let result = write(&mut output)?;
            output.flush()?;
            result
        };
        file.persist(path)?;
        Ok(result)
    };
    save().with_context(|| format!("write --output {}", path.display()))
}

pub(super) fn snapshot_query(args: &SnapshotQueryArgs) -> Result<()> {
    let file = std::fs::File::open(&args.input)
        .with_context(|| format!("open compact snapshot {}", args.input.display()))?;
    let query = memora::code::CompactSnapshotQuery {
        symbol: args.symbol.as_deref(),
        from: args.from.as_deref(),
        relation: args.relation.as_deref(),
    };
    let result = memora::code::query_compact_snapshot(file, query)?;
    if let Some(version) = result.newer_schema {
        writeln!(
            std::io::stderr().lock(),
            "graph warning code=W_NEWER_SCHEMA_MINOR detail=artifact declares schema {version}; additive records and fields may be omitted"
        )?;
    }
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    for record in result.records {
        serde_json::to_writer(&mut output, &record)?;
        output.write_all(b"\n")?;
    }
    output.flush()?;
    Ok(())
}

pub(super) fn run(service: &MemoraService, graph: CodeGraph, t: i64) -> Result<()> {
    let engine = service.engine();
    let index = engine.code_index();
    match graph {
        CodeGraph::Def {
            symbol,
            file,
            revision,
        } => {
            let rules = revision.navigation_rules(service.project())?;
            let result = match revision.head.as_deref() {
                Some(head) => index.with_revision_path_rules(rules).def_revision(
                    head,
                    &symbol,
                    file.as_deref(),
                )?,
                None => service.code_def(&symbol, file.as_deref())?,
            };
            output(result)
        }
        CodeGraph::Explain {
            symbol,
            file,
            revision,
        } => {
            let rules = revision.navigation_rules(service.project())?;
            let result = match revision.head.as_deref() {
                Some(head) => index.with_revision_path_rules(rules).explain_revision(
                    head,
                    &symbol,
                    file.as_deref(),
                )?,
                None => service.code_explain(&symbol, file.as_deref())?,
            };
            output(result)
        }
        CodeGraph::Neighbors {
            symbol,
            file,
            relation,
            direction,
            depth,
            revision,
        } => {
            let rules = revision.navigation_rules(service.project())?;
            let result = match revision.head.as_deref() {
                Some(head) => index
                    .with_revision_path_rules(rules)
                    .graph_neighbors_revision(
                        head,
                        &symbol,
                        file.as_deref(),
                        &relation,
                        &direction,
                        depth,
                    )?,
                None => service.code_neighbors(
                    &symbol,
                    file.as_deref(),
                    &relation,
                    &direction,
                    depth,
                )?,
            };
            output(result)
        }
        CodeGraph::Impact {
            symbol,
            file,
            depth,
            revision,
        } => {
            let rules = revision.navigation_rules(service.project())?;
            let result = match revision.head.as_deref() {
                Some(head) => index.with_revision_path_rules(rules).impact_revision(
                    head,
                    &symbol,
                    file.as_deref(),
                    depth,
                )?,
                None => service.code_impact(&symbol, file.as_deref(), depth)?,
            };
            output(result)
        }
        CodeGraph::Architecture {
            revision,
            resolution,
            ambiguous_scale,
            exclude_hubs_percentile,
            format,
            wiki,
            output: destination,
        } => {
            let rules = revision.rules(service.project())?;
            let report = index
                .with_revision_path_rules(rules)
                .architecture_revision(
                    revision.head.as_deref().unwrap_or("HEAD"),
                    memora::code::architecture::ArchitectureOptions {
                        resolution,
                        ambiguous_scale,
                        exclude_hubs_percentile,
                    },
                )?;
            if let Some(directory) = wiki {
                let directory = directory.join(format!(
                    "{}-{}",
                    report.revision,
                    &report.topology_hash[..16]
                ));
                std::fs::create_dir_all(&directory)?;
                for (name, text) in report.wiki_pages() {
                    write_graph_artifact(Some(&directory.join(name)), |writer| {
                        writer.write_all(text.as_bytes())?;
                        Ok(())
                    })?;
                }
                eprintln!("Architecture Wiki: {}", directory.display());
            }
            write_graph_artifact(destination.as_deref(), |writer| {
                match format.as_str() {
                    "markdown" => writer.write_all(report.markdown(false).as_bytes())?,
                    "summary" => serde_json::to_writer_pretty(&mut *writer, &report.summary(20))?,
                    _ => serde_json::to_writer_pretty(&mut *writer, &report)?,
                }
                writer.write_all(b"\n")?;
                Ok(())
            })
        }
        CodeGraph::Path {
            from,
            to,
            from_file,
            to_file,
            relation,
            undirected,
            max_hops,
            revision,
        } => {
            let rules = revision.rules(service.project())?;
            output(index.with_revision_path_rules(rules).path_revision(
                revision.head.as_deref().unwrap_or("HEAD"),
                memora::code::architecture::PathQuery {
                    from: &from,
                    from_file: from_file.as_deref(),
                    to: &to,
                    to_file: to_file.as_deref(),
                    relation: &relation,
                    directed: !undirected,
                    max_hops,
                },
            )?)
        }
        CodeGraph::Outline { file, revision } => {
            let rules = revision.rules(service.project())?;
            output(
                index
                    .with_revision_path_rules(rules)
                    .outline_revision(revision.head.as_deref().unwrap_or("HEAD"), &file)?,
            )
        }
        CodeGraph::Callers {
            symbol,
            file,
            limit,
            revision,
        } => {
            let rules = revision.rules(service.project())?;
            output(index.with_revision_path_rules(rules).callers_revision(
                revision.head.as_deref().unwrap_or("HEAD"),
                &symbol,
                file.as_deref(),
                limit,
            )?)
        }
        CodeGraph::PrOverlap { base, heads } => {
            output(index.architecture_change_overlap(&base, &heads)?)
        }
        CodeGraph::Commit { rev } => output(service.code_commit(&rev)?),
        CodeGraph::Diff { base, head } => output(service.code_diff(&base, &head)?),
        CodeGraph::SnapshotQuery(_) | CodeGraph::Setup(_) | CodeGraph::AgentGuide(_) => {
            unreachable!("standalone graph commands run before opening the workspace")
        }
        CodeGraph::Snapshot {
            revision,
            profile,
            format,
            output,
        } => {
            let profile = profile.into();
            let index = index.with_revision_path_rules(revision.rules(service.project())?);
            let head = revision.head.as_deref();
            let report = write_graph_artifact(output.as_deref(), |writer| match format {
                SnapshotFormat::Ndjson => {
                    index.write_ndjson_snapshot(head, profile, writer)?;
                    Ok(None)
                }
                SnapshotFormat::CompactNdjson => {
                    index.write_compact_snapshot(head, profile, writer)?;
                    Ok(None)
                }
                SnapshotFormat::Scip => Ok(Some(index.write_scip_snapshot(head, profile, writer)?)),
            })?;
            if let Some(report) = report {
                eprintln!("{report}");
            }
            Ok(())
        }
        CodeGraph::Symbols {
            file,
            revision,
            profile,
            output,
        } => {
            let profile = profile.into();
            let index = index.with_revision_path_rules(revision.rules(service.project())?);
            let symbols = match revision.head.as_deref() {
                Some(head) => {
                    index.symbols_revision_ndjson_profile(head, file.as_deref(), profile)?
                }
                None => index.symbols_ndjson_profile(file.as_deref(), profile)?,
            };
            write_graph_artifact(output.as_deref(), |writer| {
                Ok(writer.write_all(symbols.as_bytes())?)
            })
        }
        CodeGraph::Edges {
            from,
            to,
            relation,
            revision,
            profile,
            output,
        } => {
            let profile = profile.into();
            let index = index.with_revision_path_rules(revision.rules(service.project())?);
            let edges = match revision.head.as_deref() {
                Some(head) => index.edges_revision_ndjson_profile(
                    head,
                    from.as_deref(),
                    to.as_deref(),
                    relation.as_deref(),
                    profile,
                )?,
                None => index.edges_ndjson_profile(
                    from.as_deref(),
                    to.as_deref(),
                    relation.as_deref(),
                    profile,
                )?,
            };
            write_graph_artifact(output.as_deref(), |writer| {
                Ok(writer.write_all(edges.as_bytes())?)
            })
        }
        CodeGraph::Health => output(service.code_health()?),
        CodeGraph::Capabilities => output(service.code_capabilities()),
        CodeGraph::History { symbol } => output(service.code_history(&symbol, t)?),
    }
}
