use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use memora::mcp;
use memora::{Kind, MemoraService, Proposal, Review, State};
mod agent_guide;
mod graph_cli;
mod maintenance;
#[cfg(feature = "p2p")]
mod p2p_cli;

use std::{
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

mod checkpoint_cli;
mod code_cli;
mod commands;
mod comparison;
mod handoff_cli;
mod historical_review;
mod shared_cli;
mod skills;
mod team_cli;
mod webhook;
use checkpoint_cli::{CheckpointCmd, CheckpointHookCmd, checkpoint_publish_worker};
use code_cli::{CodeGraph, snapshot_query, write_graph_artifact};
use commands::*;
use handoff_cli::HandoffCmd;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn output(data: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(())
}
fn env_harness_session() -> Option<String> {
    for key in ["MEMORA_HARNESS_SESSION", "HARNESS_SESSION"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}
fn insert_env_trailer(
    message_file: &std::path::Path,
    source: Option<&str>,
    session: &str,
) -> Result<()> {
    if memora::handoff::skip_commit_source(source)
        || memora::handoff::skip_commit_msg(std::path::Path::new("."))
        || session.trim().is_empty()
        || session.trim().eq_ignore_ascii_case("native")
    {
        return Ok(());
    }
    let original = std::fs::read_to_string(message_file)?;
    if memora::handoff::has_harness_session_trailer(&original)
        || !memora::handoff::commit_message_has_user_content(&original)
    {
        return Ok(());
    }
    let updated = memora::handoff::insert_harness_session_trailer(&original, session)?;
    if updated != original {
        std::fs::write(message_file, updated)?;
    }
    Ok(())
}
fn main() -> Result<()> {
    let args = Args::parse();
    #[cfg(target_os = "macos")]
    if matches!(
        &args.command,
        Command::Code { graph: None, .. }
            | Command::Mcp { code: true, .. }
            | Command::Mcp {
                tools: mcp::ToolOptions {
                    code_only: true,
                    ..
                },
                ..
            }
            | Command::Mcp {
                tools: mcp::ToolOptions {
                    context_only: true,
                    ..
                },
                ..
            }
    ) {
        memora::code::TrackedTree::prepare_search_git();
    }
    #[cfg(feature = "maxscore")]
    if args.no_maxscore {
        memora::code::CodeIndex::disable_maxscore();
    }
    #[cfg(feature = "maxscore")]
    let maxscore = (!args.no_maxscore).then(memora::code::MaxScoreCache::default);
    if let Command::Memory { action } = &args.command {
        let (options, install) = match action {
            MemoryGuideCmd::Setup(options) => (options, true),
            MemoryGuideCmd::AgentGuide(options) => (options, false),
        };
        return agent_guide::run(
            args.project.as_deref(),
            agent_guide::Product::Memory,
            options,
            install,
        );
    }
    if let Command::Code {
        graph: Some(graph), ..
    } = &args.command
    {
        match graph {
            CodeGraph::SnapshotQuery(query) => return snapshot_query(query),
            CodeGraph::Setup(options) => {
                return agent_guide::run(
                    args.project.as_deref(),
                    agent_guide::Product::Graph,
                    options,
                    true,
                );
            }
            CodeGraph::AgentGuide(options) => {
                return agent_guide::run(
                    args.project.as_deref(),
                    agent_guide::Product::Graph,
                    options,
                    false,
                );
            }
            _ => {}
        }
    }
    let home = args.home.or_else(std::env::home_dir).context("no home")?;
    let db = if let Some(path) = args.db {
        path
    } else {
        memora::default_database(&home)?
    };
    #[cfg(feature = "web")]
    if let Command::Web { port, all_projects } = args.command {
        ensure!(
            !all_projects || args.project.is_none(),
            "--all-projects conflicts with --project"
        );
        let project = if all_projects {
            None
        } else {
            args.project.or_else(|| {
                let cwd = std::env::current_dir().ok()?.canonicalize().ok()?;
                let repo = memora::code::GitRepo::open(cwd.to_str()?).ok()?;
                repo.worktree_root().ok()
            })
        };
        let app = memora::web::Workbench::open(db, home, project, port)?;
        println!("{}", app.url());
        let models = app.models.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                #[cfg(unix)]
                {
                    let mut term =
                        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                            .unwrap();
                    tokio::select! {_=term.recv()=>(),_=tokio::signal::ctrl_c()=>()}
                }
                #[cfg(not(unix))]
                let _ = tokio::signal::ctrl_c().await;
            });
            models.lock().unwrap().stop_all();
            std::process::exit(0);
        });
        app.run();
        return Ok(());
    }
    if let Command::Hook { action, shared } = &args.command {
        let stdin = memora::runtime::read_hook_stdin();
        let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
        if let Ok(service) = MemoraService::open(&db, project) {
            let output_hook = match action {
                HookCmd::PromptSubmit => service.hook_prompt_submit(&stdin, now()),
                HookCmd::PreEdit | HookCmd::PostFailure => service.hook_context(
                    &stdin,
                    matches!(action, HookCmd::PostFailure),
                    *shared,
                    now(),
                ),
            };
            if !output_hook.text.is_empty() {
                println!("{}", output_hook.text);
            }
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action:
            CheckpointCmd::Hook {
                action:
                    CheckpointHookCmd::PrepareCommitMsg {
                        message_file,
                        source,
                        ..
                    },
            },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ =
                    service.checkpoint_prepare_commit_msg(message_file, source.as_deref(), now());
            }
        } else if let Some(session) = env_harness_session() {
            let _ = insert_env_trailer(message_file, source.as_deref(), &session);
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action:
            CheckpointCmd::Hook {
                action: CheckpointHookCmd::CommitMsg { message_file },
            },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ = service.checkpoint_commit_msg(message_file, now());
            }
        } else if let Some(session) = env_harness_session()
            && !memora::handoff::skip_commit_msg(std::path::Path::new("."))
        {
            let _ = insert_env_trailer(message_file, None, &session);
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action: CheckpointCmd::Hook {
            action: CheckpointHookCmd::PostCommit,
        },
    } = &args.command
    {
        if db.exists() {
            let project = args.project.clone().unwrap_or_else(|| PathBuf::from("."));
            if let Ok(service) = MemoraService::open(&db, project) {
                let _ = service.checkpoint_post_commit("hook", now());
            }
        }
        return Ok(());
    }
    if let Command::Checkpoint {
        action: CheckpointCmd::Hook { action },
    } = &args.command
    {
        let project = args.project.as_deref().unwrap_or_else(|| Path::new("."));
        match action {
            CheckpointHookCmd::PrePush {
                remote,
                destination,
            } => {
                if db.is_file() {
                    checkpoint_publish_worker(project, &db, remote, destination)?;
                }
                return Ok(());
            }
            CheckpointHookCmd::PublishAfterPush { remote } => {
                use std::io::Read;
                let destination = std::env::var("MEMORA_CHECKPOINT_PUSH_LOCATION")?;
                let mut input = String::new();
                io::stdin().read_to_string(&mut input)?;
                let service = MemoraService::open(&db, project)?;
                return service.checkpoint_publish_after_push(remote, &destination, &input);
            }
            _ => {}
        }
    }
    if matches!(args.command, Command::SourceInventory) {
        return output(memora::MemoryStore::source_inventory(
            &db,
            args.project.as_deref().unwrap_or(Path::new(".")),
        )?);
    }
    let mut service = MemoraService::open(&db, args.project.unwrap_or_else(|| PathBuf::from(".")))?;
    let t = now();
    match args.command {
        Command::Init(plan) => maintenance::initialize(&mut service, &db, &home, plan),
        Command::Status => maintenance::status(&service, &db, false),
        Command::Doctor => maintenance::status(&service, &db, true),
        Command::Daemon { action } => maintenance::run(&mut service, &db, &home, action),
        Command::Memory { .. } => unreachable!("agent guidance runs before opening the workspace"),
        Command::SourceInventory => unreachable!("inventory runs before opening the workspace"),
        Command::Discover { archives } => output(service.discover(&home, archives)),
        Command::ProposeSource { id } => output(service.propose_source(id, "local", t)?),
        Command::Scan { archives } => {
            let report = service.scan(&home, archives, t)?;
            output(&report)?;
            ensure!(
                report.errors.is_empty(),
                "some sources failed, see scan report"
            );
            Ok(())
        }
        Command::Watch { seconds, archives } => loop {
            output(service.scan(&home, archives, now())?)?;
            std::thread::sleep(Duration::from_secs(seconds));
        },
        Command::CodeDeps { path } => output(service.engine().code_index().dependencies(&path)?),
        Command::CodeIndex {
            embed,
            optimize,
            keep_journal_mode,
        } => {
            // Match the workbench so MCP readers can use the last committed
            // snapshot throughout both index refresh and graph backfill.
            if !keep_journal_mode {
                service
                    .connection()
                    .pragma_update(None, "journal_mode", "WAL")?;
            }
            let engine = service.engine();
            #[cfg(feature = "maxscore")]
            let engine = engine.with_maxscore(maxscore.as_ref());
            let index = engine.code_index();
            let mut report = if optimize {
                index.refresh_and_optimize()?
            } else {
                index.refresh()?
            };
            if embed {
                report.embedded = index.embed()?;
            }
            service.sync_graph_after_code_index(t)?;
            output(report)
        }
        Command::Code {
            query,
            limit,
            history,
            lexical,
            refine,
            no_expand,
            modules,
            rerank,
            rerank_full,
            graph,
        } => {
            if let Some(graph) = graph {
                return code_cli::run(&service, graph, t);
            }
            let query = query.context("provide a search query or a graph subcommand")?;
            let engine = service.engine();
            #[cfg(feature = "maxscore")]
            let engine = engine.with_maxscore(maxscore.as_ref());
            let options = memora::code::CodeOptions {
                limit,
                semantic: !lexical,
                history,
                expand: !no_expand,
                modules,
            };
            output(if refine {
                engine.code_refined(&query, options, t)?
            } else if rerank_full {
                engine.code_reranked_full(&query, options, t)?
            } else if let Some(mode) = rerank {
                #[cfg(feature = "jev")]
                if matches!(mode, RerankMode::Bilingual | RerankMode::Jev) {
                    return output(memora::jev::search(
                        &engine,
                        &query,
                        options,
                        t,
                        matches!(mode, RerankMode::Jev),
                    )?);
                }
                let policy = match mode {
                    #[cfg(feature = "jev")]
                    RerankMode::Bilingual | RerankMode::Jev => unreachable!(),
                    RerankMode::Always => memora::code::RerankPolicy::Always,
                    RerankMode::Laya => memora::code::RerankPolicy::Laya,
                    RerankMode::Gar => memora::code::RerankPolicy::Gar,
                    RerankMode::Auto => memora::code::RerankPolicy::Auto,
                };
                engine.code_with_rerank_policy(&query, options, t, policy)?
            } else {
                engine.code_with_options(&query, options, t)?
            })
        }
        Command::Search {
            query,
            limit,
            active,
        } => output(service.search(Some(&query), active.then_some(State::Active), limit, t)?),
        Command::Embed { history, english } => {
            let coverage = service.embed(history, t, |done, total| {
                eprintln!("Embedding {done}/{total}")
            })?;
            if english {
                let changed = service
                    .index_english(t, |n, total| eprintln!("English summaries {n}/{total}"))?;
                eprintln!("English summaries updated: {changed}");
            }
            output(coverage)
        }
        Command::Sources => output(service.counts()?),
        Command::Inbox { limit } => output(service.inbox(limit, t)?),
        Command::Curate {
            limit,
            per_topic,
            apply,
            reset,
        } => {
            if reset {
                service.reset_curation()?;
                output(serde_json::json!({"enabled":false}))
            } else {
                output(service.curate(limit, per_topic, apply, t)?)
            }
        }
        Command::Webhook { action } => webhook::run(&service, action),
        Command::Team { action } => output(team_cli::run(&service, action, t)?),
        Command::Shared { action } => shared_cli::run(&service, action, t),
        Command::Recall {
            shared,
            task,
            budget,
            files,
            symbols,
            trace,
        } => {
            let request = memora::ContextRequest {
                task,
                files,
                symbols,
                budget,
                limit: None,
            };
            if trace {
                output(service.inspect(&request, t)?)
            } else {
                output(service.recall_with_rules(
                    &request,
                    memora::runtime::Channel::Cli,
                    shared,
                    t,
                )?)
            }
        }
        Command::Sessions {
            query,
            agent,
            limit,
            offset,
        } => output(service.engine().search_sessions(
            &memora::session::SessionQuery {
                query: &query,
                agent: agent.as_deref(),
                kind: None,
                limit,
                offset,
            },
            t,
        )?),
        Command::Session {
            occurrence,
            before,
            after,
        } => output(service.engine().session_window(occurrence, before, after)?),
        Command::Explain { id } => output(service.explain(id, t)?),
        Command::Store {
            scope,
            content,
            kind,
            topic,
            replaces,
            valid_until,
        } => output(service.propose_with_scope(
            "local",
            Proposal {
                content,
                kind: kind.into(),
                topic,
                replaces,
                valid_until,
            },
            t,
            scope == "repository",
        )?),
        Command::Review {
            id,
            action,
            against_memory,
            sessions,
            include_deleted,
            location_only,
        } => {
            if let Some(query) = against_memory {
                output(historical_review::run(
                    &service,
                    &query,
                    sessions,
                    include_deleted,
                    location_only,
                    t,
                )?)
            } else {
                output(service.review(
                    id.context("missing memory id")?,
                    action.context("missing review action")?.into(),
                    "local",
                    t,
                )?)
            }
        }
        Command::Distill {
            content,
            observations,
            kind,
        } => output(service.distill("local", observations, content, kind.into(), t)?),
        #[cfg(feature = "web")]
        Command::Web { .. } => unreachable!(),
        Command::Consolidate { port } => {
            let report =
                service.consolidate_with_port(port, |i, n| eprintln!("Local inference {i}/{n}"))?;
            let _ = service.lifecycle_sweep("local", t);
            output(report)
        }
        Command::Reconcile {
            pending,
            inspect,
            dismiss,
            chat_port,
            stage_for,
            suggestions,
            approve_suggestion,
            reject_suggestion,
        } => {
            if suggestions {
                output(comparison::suggestions(&service)?)
            } else if let Some(id) = approve_suggestion.or(reject_suggestion) {
                output(comparison::decide(
                    &service,
                    id,
                    approve_suggestion.is_some(),
                )?)
            } else if let Some(id) = pending {
                output(service.compare_pending(id, t)?)
            } else if let Some(id) = inspect {
                if let (Some(target), Some(port)) = (stage_for, chat_port) {
                    output(comparison::stage(&service, id, target, port)?)
                } else {
                    output(comparison::inspect(&service, id, chat_port)?)
                }
            } else if let Some(id) = dismiss {
                service.dismiss_comparison(id, t)?;
                output(serde_json::json!({"dismissed": id}))
            } else {
                output(service.reconcile(t)?)
            }
        }
        Command::Lifecycle { action } => match action {
            LifecycleCmd::Status { id } => output(service.lifecycle_status(id, t)?),
            LifecycleCmd::Sweep => output(service.lifecycle_sweep("local", t)?),
            LifecycleCmd::List => output(service.lifecycle_reviews(true)?),
        },
        Command::Reindex => service.reindex(),
        #[cfg(feature = "acp")]
        Command::Acp => memora::runtime::serve_acp(service),
        Command::Mcp {
            agent,
            session,
            code,
            tools,
        } => {
            #[cfg(feature = "maxscore")]
            let tools = mcp::ToolOptions {
                maxscore: !args.no_maxscore,
                ..tools
            };
            mcp::serve_with_catalog(service, agent, code, session, tools)
        }
        Command::Knowledge { command } => match command {
            KnowledgeCmd::Discover {
                scope,
                llm_port,
                model,
                limit,
                stage,
            } => output(service.knowledge_discover(&scope, llm_port, &model, limit, stage, t)?),
            KnowledgeCmd::Build => output(service.knowledge_build(t)?),
            KnowledgeCmd::Query {
                query,
                limit,
                candidates,
            } => output(service.knowledge_query(&query, candidates, limit, t)?),
            KnowledgeCmd::Inspect { id } => output(service.knowledge_inspect(&id, t)?),
            KnowledgeCmd::Expand {
                id,
                mode,
                candidates,
            } => output(service.knowledge_expand(
                &id,
                memora::knowledge::QueryMode::parse(&mode)?,
                candidates,
                t,
            )?),
            KnowledgeCmd::Review { id, action } => output(service.knowledge_review(
                &id,
                memora::knowledge::ReviewAction::parse(&action)?,
                "local",
                t,
            )?),
        },
        Command::TaskContext {
            query,
            intent,
            budget,
            budget_tokens,
            sessions,
            lexical,
            sources,
            expected_head,
            review_base,
        } => {
            let request = memora::runtime::TaskRequest {
                query: &query,
                intent: &intent,
                budget: budget.unwrap_or(if budget_tokens.is_some() { 65536 } else { 8192 }),
                sessions,
                semantic: !lexical,
                workspace: "default",
            };
            let mut nav = Default::default();
            let wire = if sources.is_empty() {
                serde_json::to_string(&service.task_for(
                    memora::runtime::Channel::Cli,
                    request,
                    &mut nav,
                    t,
                    budget_tokens,
                )?)?
            } else {
                let sources = sources
                    .iter()
                    .map(|s| memora::runtime::EvidenceSource::parse(s))
                    .collect::<Result<Vec<_>>>()?;
                serde_json::to_string(&service.task_evidence(
                    request,
                    memora::runtime::TaskEvidenceOptions {
                        sources: &sources,
                        expected_head: expected_head.as_deref(),
                        review_base: review_base.as_deref(),
                    },
                    &mut nav,
                    t,
                    budget_tokens,
                )?)?
            };
            println!("{wire}");
            Ok(())
        }
        Command::ContextPack {
            query,
            mode,
            budget,
            candidates,
        } => {
            let mut request = memora::PackRequest::new(query);
            request.mode = Some(mode);
            request.budget = Some(budget);
            request.include_candidates = candidates;
            output(service.context_pack(&request, t)?)
        }
        Command::Checkpoint { action } => checkpoint_cli::run(&mut service, action, &db, t),
        Command::SessionConvert {
            from,
            provider,
            to,
            portable,
        } => {
            let text = std::fs::read_to_string(&from)?;
            print!(
                "{}",
                service.session_convert(
                    &text,
                    memora::portable_session::Provider::parse(&provider)?,
                    portable,
                    memora::portable_session::ExportTarget::parse(&to)?,
                )?
            );
            Ok(())
        }
        Command::Continue {
            from,
            provider,
            on,
            name,
            branch,
            dirty,
            include_uncommitted,
        } => output(service.continue_on(&memora::runtime::ContinueRequest {
            source: memora::runtime::ContinueSource::Path(from),
            provider: memora::portable_session::Provider::parse(&provider)?,
            target: memora::handoff::ContinueTarget::parse(&on)?,
            name,
            branch,
            dirty: memora::handoff::DirtyPolicy::parse(&dirty)?,
            include_uncommitted,
        })?),
        Command::Handoff { action } => handoff_cli::run(&mut service, *action, t),
        Command::Verify => output(service.verify("local", t)?),
        Command::Patterns { action } => match action {
            PatternsCmd::Skills {
                id,
                install,
                record,
            } => output(skills::run(&service, id, install, record, t)?),
            PatternsCmd::Run => output(service.distill_patterns(t)?),
            PatternsCmd::List { id } => output(service.distill_candidates(id, t)?),
        },
        Command::Graph { action } => match action {
            GraphCmd::Evidence(command) => graph_cli::run(&service, command, t),
            GraphCmd::Contracts { peer, base } => output(memora::code::contracts::impact(
                service.project(),
                &peer,
                base.as_deref(),
            )?),
            GraphCmd::Backfill => output(service.graph_sync(t)?),
            GraphCmd::Traverse {
                kind,
                key,
                stable_id,
                path,
                name,
                depth,
                node_kinds,
                edge_kinds,
                limit,
                cross_repo,
            } => output(service.graph_traverse(
                &memora::runtime::TraverseRequest {
                    kind,
                    key,
                    stable_id,
                    path,
                    name,
                    depth: Some(depth),
                    node_kinds,
                    edge_kinds,
                    limit: Some(limit),
                    cross_repo,
                },
                t,
            )?),
        },
        Command::Anchored {
            path,
            stable_id,
            symbol,
            all,
        } => output(service.anchored(
            path.as_deref(),
            stable_id.as_deref(),
            symbol.as_deref(),
            !all,
            t,
        )?),
        Command::Locus {
            id,
            path,
            stable_id,
            symbol,
            body_hash,
            file_digest,
            signature,
        } => {
            service.bind_locus(
                id,
                &memora::CodeLocus {
                    path,
                    stable_id: stable_id.unwrap_or_default(),
                    symbol_name: symbol.unwrap_or_default(),
                    body_hash: body_hash.unwrap_or_default(),
                    file_digest: file_digest.unwrap_or_default(),
                    signature: signature.unwrap_or_default(),
                },
            )?;
            output(service.loci(id)?)
        }
        Command::RecommendDependencies {
            id,
            path,
            stable_id,
            symbol,
            limit,
        } => {
            let limit = limit.clamp(1, 3);
            let report = match (id, path.as_deref()) {
                (Some(id), None) => service.recommend_memory_dependencies(id, limit)?,
                (None, Some(path)) => service.recommend_locus_dependencies(
                    path,
                    stable_id.as_deref(),
                    symbol.as_deref(),
                    limit,
                )?,
                _ => anyhow::bail!("provide exactly one of --id or --path"),
            };
            output(report)
        }
        Command::Hook { .. } => Ok(()),
    }
}
