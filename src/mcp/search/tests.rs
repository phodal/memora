use super::*;
use crate::mcp::Server;

mod catalog {
    use super::*;
    use rmcp::model::ToolAnnotations;

    fn tool(
        name: &'static str,
        title: &'static str,
        description: &'static str,
        read: bool,
    ) -> Tool {
        Tool::new(name, description, serde_json::Map::new())
            .with_title(title)
            .with_annotations(ToolAnnotations::new().read_only(read))
    }

    #[test]
    fn bilingual_titles_are_read_from_the_supplied_catalog() {
        let list = tool("orchard.list", "列出果园", "List orchards", true);
        let water = tool("orchard.irrigate", "浇灌果园", "Irrigate orchards", false);
        let other = tool("estuary.list", "列出河口", "List estuaries", true);
        for tools in [
            vec![water.clone(), other.clone(), list.clone()],
            vec![list.clone(), other.clone(), water.clone()],
        ] {
            let index = Index::new(tools);
            for (query, name) in [
                ("列出果园", "orchard.list"),
                ("list orchards", "orchard.list"),
                ("orchard list", "orchard.list"),
                ("浇灌果园", "orchard.irrigate"),
                ("irrigate orchards", "orchard.irrigate"),
                ("列出河口", "estuary.list"),
            ] {
                assert_eq!(index.search(query).names.first(), Some(&name), "{query}");
            }
            assert_eq!(
                index.search("orchard.").names,
                ["orchard.irrigate", "orchard.list"]
            );
            assert_eq!(
                index.preload("orchard.irrigate then orchard.list"),
                ["orchard.list"]
            );
        }
    }

    #[test]
    fn common_tool_actions_get_deterministic_chinese_aliases() {
        let index = Index::new(vec![
            tool(
                "memory.search",
                "Search memories",
                "Find approved memories",
                true,
            ),
            tool(
                "memory.recall",
                "Recall memories",
                "Recall approved memories",
                true,
            ),
            tool("memory.store", "Store memory", "Propose a memory", false),
            tool(
                "memory.recommend_dependencies",
                "Suggest dependencies",
                "Preview dependencies",
                true,
            ),
            tool(
                "memory.bind_dependencies",
                "Bind dependencies",
                "Bind dependencies",
                false,
            ),
        ]);
        assert_eq!(
            index.search("推荐记忆依赖").names.first(),
            Some(&"memory.recommend_dependencies")
        );
        assert_eq!(
            index.search("绑定记忆依赖").names.first(),
            Some(&"memory.bind_dependencies")
        );
        assert_eq!(
            index.search("搜索记忆").names.first(),
            Some(&"memory.search")
        );
        assert_eq!(
            index.search("召回记忆").names.first(),
            Some(&"memory.recall")
        );
        assert_eq!(
            index.search("保存记忆").names.first(),
            Some(&"memory.store")
        );
    }

    #[test]
    fn only_supplied_metadata_can_link_a_phrase_to_a_name() {
        for (first, second) in [
            ("memory.verify", "delta.scan"),
            ("delta.scan", "memory.verify"),
        ] {
            let index = Index::new(vec![
                tool(first, "读取湿度", "Measure humidity", true),
                tool(second, "验证证据", "Check tampering", true),
            ]);
            assert_eq!(index.search("湿度").names, [first]);
            assert_eq!(index.search("tampering").names, [second]);
            assert!(index.search("篡改").names.is_empty());
            assert!(index.search("knowledge.inspect").names.is_empty());
        }
    }

    #[test]
    fn annotations_control_adaptive_reads_even_for_familiar_names() {
        let index = Index::new(vec![
            tool("delta.list", "编辑站点", "Edit station", false),
            tool("delta.freeze", "读取站点", "Read station", true),
            Tool::new("delta.get", "Visit station", serde_json::Map::new()),
        ]);
        assert_eq!(
            index.planner.reads,
            HashSet::from(["delta.freeze".to_string()])
        );
        assert_eq!(
            index.preload("delta.list then delta.freeze"),
            ["delta.freeze"]
        );
        assert_eq!(
            index.preload("delta.get then delta.freeze"),
            ["delta.freeze"]
        );
        assert_eq!(index.search("delta.list").names, ["delta.list"]);
        assert!(!index.search("read station").names.contains(&"delta.list"));
    }

    #[test]
    fn schema_types_decide_numeric_boundaries_without_indexing_values() {
        let mut t = tool("orchard.count", "清点果树", "Count fruit trees", true);
        std::sync::Arc::make_mut(&mut t.input_schema).insert(
            "properties".into(),
            serde_json::json!({"rows":{"type":["integer","null"]},"tag":{"type":"string"}}),
        );
        let index = Index::new(vec![t]);
        assert_eq!(index.search("按rows=7清点果树").names, ["orchard.count"]);
        for query in ["tag=7清点果树", "tag=orchard.count", "tag=trees"] {
            assert!(index.search(query).names.is_empty(), "{query}");
        }
    }
}

fn index(code: bool) -> Index {
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| code || !t.name.starts_with("code."));
    Index::new(tools)
}

#[test]
fn schema_links_reject_mismatched_inputs_and_writes() {
    use rmcp::model::ToolAnnotations;
    use serde_json::json;
    let schema = |v: serde_json::Value| v.as_object().unwrap().clone();
    let provider = Tool::new("ledger.enumerate", "List entries", schema(json!({})))
        .with_annotations(ToolAnnotations::new().read_only(true))
        .with_raw_output_schema(schema(json!({"properties":{"ref":{"type":"integer"}}})).into());
    let target = Tool::new(
        "ledger.inspect",
        "Inspect entry",
        schema(json!({
            "required":["ref"],"properties":{"ref":{"type":"integer"}}
        })),
    )
    .with_annotations(ToolAnnotations::new().read_only(true));
    let tools = vec![provider.clone(), target.clone()];
    let idx = Index::new(tools);
    assert_eq!(
        idx.planner.paths["ledger.inspect"].provider,
        "ledger.enumerate"
    );
    assert_eq!(
        idx.preload("inspect ledger"),
        ["ledger.inspect", "ledger.enumerate"]
    );
    assert_eq!(
        idx.preload("inspect ledger."),
        idx.preload("inspect ledger")
    );
    assert_eq!(idx.preload("ledger."), idx.search("ledger.").names);
    assert_eq!(idx.search("inspect ledger").names, ["ledger.inspect"]);
    assert_eq!(
        idx.plan("inspect ledger"),
        ["ledger.enumerate", "ledger.inspect"]
    );
    assert_eq!(idx.preload("inspect ledger ref=7"), ["ledger.inspect"]);
    assert!(reads::follows(&provider, &target, &json!([{"ref":1}])));
    assert!(!reads::follows(&provider, &target, &json!({"ref":"1"})));
    let mut other = provider.clone();
    other.name = "ledger.duplicate".into();
    assert!(reads::paths(&[other, provider.clone(), target.clone()]).is_empty());
    let mut mismatch = target.clone();
    std::sync::Arc::make_mut(&mut mismatch.input_schema)
        .get_mut("properties")
        .unwrap()["ref"]["type"] = json!("string");
    let mut multiple = target.clone();
    std::sync::Arc::make_mut(&mut multiple.input_schema)
        .insert("required".into(), json!(["ref", "token"]));
    let mut foreign = target.clone();
    foreign.name = "inventory.inspect".into();
    let write = target.with_annotations(ToolAnnotations::new().read_only(false));
    for invalid in [mismatch, multiple, foreign, write] {
        assert!(reads::paths(&[provider.clone(), invalid.clone()]).is_empty());
        assert!(!reads::follows(&provider, &invalid, &json!({"ref":1})));
    }
}

#[test]
fn preload_respects_exclusions_and_explicit_destinations() {
    let index = index(true);
    for task in [
        "checkpoint.list then show code.def",
        "list checkpoints then show the function definition",
        "list checkpoints then show approved domain knowledge",
        "list checkpoints then delete the latest one",
        "checkpoint.record then show its changed file",
    ] {
        let preload = index.preload(task);
        assert_eq!(preload.first(), index.search(task).names.first(), "{task}");
    }
    assert_eq!(
        index.preload("checkpoint.list do not save then show it"),
        ["checkpoint.list"]
    );
    assert!(
        index
            .preload("list checkpoints then delete the latest one")
            .is_empty()
    );
}

#[test]
fn enabled_router_is_the_catalog() {
    let all = index(true);
    for name in &all.names {
        assert_eq!(all.search(name).names, [name], "{name}");
    }
    let restricted = index(false);
    for query in [
        "code.",
        "code.def",
        "请调用 code.def",
        "代码搜索",
        "code search",
        "tool.search",
        "id=123 expected_version=4",
        "approve pending memory",
        "删除记忆",
        "what is the weather",
    ] {
        assert!(restricted.search(query).names.is_empty(), "{query}");
    }
    assert_eq!(restricted.search("handoff.").names.len(), 11);
}

#[test]
fn explicit_chains_obey_the_router_and_never_add_an_earlier_write() {
    let idx = index(false);
    assert_eq!(
        idx.plan("knowledge.query then knowledge.inspect then memory.explain"),
        ["knowledge.query", "knowledge.inspect", "memory.explain"]
    );
    assert_eq!(
        idx.preload("checkpoint.list then checkpoint.show"),
        ["checkpoint.show", "checkpoint.list"]
    );
    assert_eq!(
        idx.search("checkpoint.list 然后 checkpoint.show").names,
        ["checkpoint.show"]
    );
    assert_eq!(
        idx.preload("memory.store then memory.list"),
        ["memory.list"]
    );
    assert_eq!(
        idx.preload("memory.list then memory.store"),
        ["memory.store"]
    );
    assert_eq!(idx.preload("checkpoint.show"), ["checkpoint.show"]);
    assert!(idx.preload("code.def").is_empty());
    assert!(idx.search("id=42 expected_version=3").names.is_empty());
    assert_eq!(
        without_assignments("list memories topic=42删除", &idx.numeric),
        "list memories"
    );
    assert_eq!(
        without_assignments("按limit=8查找 topic=memory.store", &idx.numeric),
        "按 查找"
    );
}

#[test]
fn plans_stay_bounded_and_exclude_disabled_routes() {
    let mut tools = Server::tool_router().list_all();
    tools.retain(|t| t.name != "knowledge.inspect" && t.name != "memory.explain");
    let idx = Index::new(tools);
    for query in [
        "Who is the author of the domain knowledge?",
        "Who wrote the project memory and domain knowledge?",
        "Show the latest checkpoint and session handoff",
        "knowledge.query then knowledge.inspect then memory.explain",
        "checkpoint.",
    ] {
        let plan = idx.plan(query);
        assert!(plan.len() <= SHORTLIST);
        assert!(!plan.contains(&"knowledge.inspect") && !plan.contains(&"memory.explain"));
    }
    assert_eq!(idx.plan("checkpoint."), idx.preload("checkpoint."));
}

mod quality;

#[test]
fn nested_schema_fields_are_searchable_but_instance_values_are_not() {
    let mut t = Tool::new("clock", "Tick", serde_json::Map::new());
    std::sync::Arc::make_mut(&mut t.input_schema).insert("properties".into(),
        serde_json::json!({"latitude":{"type":"string","default":"secret","examples":["sensitive"]}}));
    let result =
        serde_json::json!({"items":{"properties":{"timezone":{"description":"locality"}}}});
    let t = t.with_raw_output_schema(result.as_object().unwrap().clone().into());
    let idx = Index::new(vec![t]);
    for q in ["latitude", "timezone", "locality"] {
        assert_eq!(idx.search(q).names, ["clock"]);
    }
    for q in ["secret", "sensitive"] {
        assert!(idx.search(q).names.is_empty());
    }
}
