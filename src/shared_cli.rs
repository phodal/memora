use super::*;
use memora_memory::shared::{Channel, Proposal};

#[derive(clap::ValueEnum, Clone, Copy)]
pub(super) enum Recipient {
    Cli,
    Mcp,
    Hook,
}
impl From<Recipient> for Channel {
    fn from(value: Recipient) -> Self {
        match value {
            Recipient::Cli => Self::Cli,
            Recipient::Mcp => Self::Mcp,
            Recipient::Hook => Self::Hook,
        }
    }
}
#[derive(Subcommand)]
pub(super) enum SharedCmd {
    /// Write an independent, pending rule. A group narrows eligibility. No grant is implicit.
    Propose {
        body: String,
        #[arg(long)]
        topic: String,
        /// Literal phrase required in the task, file path or symbol.
        #[arg(long)]
        when: String,
        #[arg(long)]
        group: Option<String>,
        #[arg(long)]
        replaces: Option<i64>,
        /// Require continued approval of a local memory. Repeat for additional prerequisites.
        #[arg(long)]
        support: Vec<i64>,
    },
    /// Review an authored revision. Replacements require fresh grants.
    Review {
        revision: i64,
        #[arg(value_parser=["approve","reject","revoke"])]
        action: String,
    },
    /// Add a logical target project to a group managed by the current authoring project.
    Join { group: String, target: PathBuf },
    /// Remove a logical target and invalidate its previous group grants.
    Leave { group: String, target: PathBuf },
    /// Allow a target to use this revision in one explicitly enabled channel.
    Grant {
        revision: i64,
        target: PathBuf,
        channel: Recipient,
    },
    /// Stop delivery to a target in one channel.
    Withdraw {
        revision: i64,
        target: PathBuf,
        channel: Recipient,
    },
    /// Withdraw by grant ID even when the original target no longer exists.
    WithdrawGrant { id: i64 },
    /// Inspect authored rules, support and delivery counts.
    List,
}

pub(super) fn run(s: &MemoraService, cmd: SharedCmd, t: i64) -> Result<()> {
    match cmd {
        SharedCmd::Propose {
            body,
            topic,
            when,
            group,
            replaces,
            support,
        } => {
            return output(s.propose_shared(
                Proposal {
                    body,
                    topic,
                    condition: when,
                    group,
                    previous: replaces,
                    support,
                },
                t,
            )?);
        }
        SharedCmd::Review { revision, action } => s.review_shared(
            revision,
            match action.as_str() {
                "approve" => Review::Approve,
                "reject" => Review::Reject,
                "revoke" => Review::Revoke,
                _ => anyhow::bail!("unsupported transition"),
            },
            t,
        )?,
        SharedCmd::Join { group, target } => s.shared_member(&group, &target, true, t)?,
        SharedCmd::Leave { group, target } => s.shared_member(&group, &target, false, t)?,
        SharedCmd::Grant {
            revision,
            target,
            channel,
        } => s.shared_grant(revision, &target, channel.into(), true, t)?,
        SharedCmd::Withdraw {
            revision,
            target,
            channel,
        } => s.shared_grant(revision, &target, channel.into(), false, t)?,
        SharedCmd::WithdrawGrant { id } => s.withdraw_grant(id, t)?,
        SharedCmd::List => return output(s.shared_list(t)?),
    }
    output(serde_json::json!({"ok":true}))
}
