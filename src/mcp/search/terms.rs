//! Localized metadata terms. Translate individual catalog words, never queries
//! or tool IDs. Unknown words supply no evidence. No changes to the wire schema.
use tool_retrieval::Document;

pub(super) fn localized(doc: &Document) -> String {
    // The leading sentence states the operation. Later sentences often
    // mention other tools, exclusions, examples or recovery instructions.
    let summary = doc.description.split(". ").next().unwrap_or_default();
    let mut words = std::collections::BTreeSet::new();
    for field in [&*doc.name, summary] {
        for term in field.split(|c: char| !c.is_ascii_alphabetic()) {
            if let Some(gloss) = gloss(&term.to_ascii_lowercase()) {
                words.extend(gloss.split_whitespace());
            }
        }
    }
    words.into_iter().collect::<Vec<_>>().join(" ")
}

fn gloss(word: &str) -> Option<&'static str> {
    Some(match word {
        "accept" => "接受 接收 接手 认领",
        "active" | "current" => "当前 有效 生效",
        "agent" | "agents" => "助手 智能体 代理",
        "anchor" | "anchored" => "锚定 绑定 关联 锚点",
        "approved" | "reviewed" | "confirmed" => "已确认 已批准 已采纳 已审核",
        "architecture" => "架构 模块 结构",
        "assemble" => "组装 整理 汇总",
        "backfill" | "rebuild" => "重建 回填",
        "branch" => "分支",
        "build" | "extract" => "构建 提取 生成",
        "call" | "calls" => "调用",
        "callers" | "caller" => "调用方 调用者 谁调用 调用点",
        "callees" | "callee" => "被调用 下游",
        "cancel" => "取消 撤销 作废",
        "candidates" => "候选",
        "capabilities" | "supported" => "支持 能力 特性",
        "chain" => "链路 调用链",
        "change" | "changed" | "changes" | "changing" => "修改 改动 变更 变化",
        "checkpoint" | "checkpoints" => "检查点",
        "code" => "代码 源码",
        "commit" | "commits" => "提交",
        "communities" | "community" => "社区 社群",
        "compare" | "diff" => "差异 对比 比较",
        "complete" | "close" => "完成 结束 关闭",
        "conflict" => "冲突",
        "consume" | "consumed" => "消费 已用 使用完毕",
        "context" => "上下文",
        "continue" => "继续 接续",
        "contributing" => "贡献者 贡献",
        "conventions" => "约定 规范 惯例",
        "convert" => "转换 转换格式",
        "correlate" | "linked" => "关联 对应",
        "coverage" => "覆盖",
        "create" => "创建 新建",
        "cursor" => "游标 分页",
        "cycles" => "循环 环路",
        "decisions" => "决策 决定",
        "def" | "definition" | "definitions" => "定义 声明",
        "dependency" => "依赖",
        "directory" => "目录",
        "distill" | "distilled" => "提炼 归纳 蒸馏",
        "domain" => "领域",
        "drift" | "drifted" => "漂移 偏移 过期",
        "edges" => "关系边 边集",
        "entity" | "entities" => "实体",
        "envelope" => "信封 封装",
        "evidence" => "证据 依据",
        "expand" => "展开 扩展",
        "explain" => "解释 说明 来源",
        "export" => "导出 打包",
        "fetch" | "pull" => "拉取",
        "file" | "files" => "文件",
        "find" | "locate" | "query" | "search" => "查找 查询 搜索 检索 定位",
        "freeze" => "冻结 固化",
        "get" | "read" | "show" => "查看 读取 获取 详情 展示",
        "graph" | "graphs" => "图谱 关系图",
        "handoff" | "handoffs" => "交接 移交 交接单",
        "hashes" | "sha" => "哈希 摘要 散列",
        "health" => "健康 状况",
        "history" | "historical" => "历史 演变",
        "hubs" => "枢纽 核心",
        "impact" => "影响 波及 范围",
        "implementation" => "实现",
        "import" => "导入",
        "inbound" => "入向 入边",
        "index" => "索引",
        "inspect" => "查看 检查 详情",
        "integrity" => "完整性",
        "intent" => "意图",
        "knowledge" => "知识",
        "languages" => "语言",
        "lease" => "租约 租期",
        "lifecycle" => "生命周期",
        "line" | "lines" => "行号 行范围",
        "list" => "列出 清单 列表 有哪些 罗列",
        "memory" | "memories" => "记忆",
        "neighbors" => "邻居 相邻 邻接",
        "node" | "nodes" => "节点",
        "outbound" => "出向 出边",
        "outline" => "大纲 轮廓",
        "overlap" => "重叠 交集",
        "pack" | "packet" => "上下文包 数据包",
        "path" => "路径",
        "patterns" | "pattern" => "模式 规律",
        "pending" => "待审",
        "pr" => "合并请求 拉取请求",
        "preferences" => "偏好",
        "prepare" => "准备 发起",
        "project" => "项目 工程",
        "propose" | "proposed" => "提议 建议 提案",
        "provenance" => "来源 溯源",
        "queue" | "sweep" => "排队 清扫 扫描 复审",
        "recall" => "召回 回忆",
        "record" => "记录 新增",
        "recover" => "恢复 重新认领",
        "refresh" => "刷新 更新",
        "reject" => "拒绝 驳回",
        "relation" | "relations" => "关系 关联",
        "remote" => "远端 远程",
        "renew" => "续期 续租 延长",
        "resume" => "恢复 接续",
        "revision" => "版本 修订",
        "review" => "审核 审查",
        "rules" => "规则",
        "semantic" => "语义",
        "session" | "sessions" => "会话 对话",
        "shortest" => "最短",
        "snapshot" => "快照",
        "source" => "源码 来源",
        "stale" => "过期 失效",
        "status" => "状态",
        "supersede" | "replacement" => "替代 替换 取代",
        "symbol" | "symbols" => "符号 函数",
        "task" => "任务",
        "tests" => "测试",
        "traverse" | "walk" => "遍历 多跳",
        "update" => "更新 修改 修订",
        "verify" => "验证 校验 核验",
        "workitem" => "工作项 工单",
        "worktree" => "工作树",
        _ => return None,
    })
}

// A task hint may mention a specific operation without the word "code".
// Match only the tool's own operation, never words elsewhere in its prose.
pub(super) fn operation_matches(operation: &str, query: &str) -> bool {
    if operation.len() < 2 {
        return false;
    }
    let singular = operation.strip_suffix('s').unwrap_or(operation);
    let aliases = gloss(operation);
    query.split(|c: char| !c.is_ascii_alphabetic()).any(|word| {
        word == operation || word == singular || (aliases.is_some() && gloss(word) == aliases)
    }) || aliases.is_some_and(|terms| terms.split_whitespace().any(|term| query.contains(term)))
}
