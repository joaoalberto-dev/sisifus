use std::{collections::BTreeMap, sync::Arc};

use futures::future::BoxFuture;
use sisifus_core::{DecidedBy, PermissionDecision, PermissionPolicy, ToolCall};

use crate::{
    approval::{Approval, Approver},
    contract::Access,
    registry::Propose,
};

/// The access levels granted by default. Writing is never granted: each call is asked of the
/// user (ADR 0015). A level for running processes would be denied until it is granted here on
/// purpose.
const GRANTED: &[Access] = &[Access::Pure, Access::ReadProject];

/// What the model reads when the user refuses a change.
const REFUSED: &str = "the user refused this change. Ask them what to do instead of trying again.";

/// Refuses every tool call. This is the policy to use when nothing else was configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAll;

impl PermissionPolicy for DenyAll {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move { deny(call) })
    }
}

/// Allows a call when the access level its tool declared is granted. For a tool of level
/// `WriteProject`, it computes what the call would change and asks the user, through the
/// approver of the binary. It refuses every other call, including one to a name it does not
/// know.
///
/// It is built from the same registry as the tools, so the two cannot disagree.
#[derive(Clone)]
pub(crate) struct ToolPolicy {
    levels: BTreeMap<String, Access>,
    granted: &'static [Access],
    /// How to describe a call to each writing tool, by name.
    proposers: BTreeMap<String, Propose>,
    approver: Option<Arc<dyn Approver>>,
}

impl ToolPolicy {
    /// The level of each tool, by name, with the levels granted by default.
    pub(crate) fn new<'a>(levels: impl IntoIterator<Item = (&'a str, Access)>) -> Self {
        Self::with_grants(levels, GRANTED)
    }

    fn with_grants<'a>(
        levels: impl IntoIterator<Item = (&'a str, Access)>,
        granted: &'static [Access],
    ) -> Self {
        Self {
            levels: levels
                .into_iter()
                .map(|(name, access)| (name.to_owned(), access))
                .collect(),
            granted,
            proposers: BTreeMap::new(),
            approver: None,
        }
    }

    /// Asks `approver` about the calls to the writing tools in `proposers`. A writing tool
    /// without both is refused, like any level that is not granted.
    pub(crate) fn asking<'a>(
        mut self,
        proposers: impl IntoIterator<Item = (&'a str, Propose)>,
        approver: Option<Arc<dyn Approver>>,
    ) -> Self {
        self.proposers = proposers
            .into_iter()
            .map(|(name, propose)| (name.to_owned(), propose))
            .collect();
        self.approver = approver;
        self
    }

    /// Whether a tool of this level may run.
    pub(crate) fn grants(&self, access: Access) -> bool {
        self.granted.contains(&access)
    }
}

impl PermissionPolicy for ToolPolicy {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move {
            let Some(&access) = self.levels.get(&call.name) else {
                return deny(call);
            };
            if self.grants(access) {
                return PermissionDecision::Allow {
                    by: DecidedBy::Policy,
                };
            }
            let (Access::WriteProject, Some(propose), Some(approver)) =
                (access, self.proposers.get(&call.name), &self.approver)
            else {
                return deny(call);
            };
            // A change that cannot be described, or applied, is refused without asking: the
            // user is asked only about a change that can be made.
            let proposal = match propose(call.arguments.clone()).await {
                Ok(proposal) => proposal,
                Err(error) => {
                    return PermissionDecision::Deny {
                        reason: error.to_string(),
                        by: DecidedBy::Policy,
                    };
                }
            };
            match approver.ask(call, proposal).await {
                Approval::Allow => PermissionDecision::Allow {
                    by: DecidedBy::User,
                },
                Approval::Refuse => PermissionDecision::Deny {
                    reason: REFUSED.into(),
                    by: DecidedBy::User,
                },
            }
        })
    }
}

fn deny(call: &ToolCall) -> PermissionDecision {
    PermissionDecision::Deny {
        reason: format!("the tool `{}` is not allowed in this session", call.name),
        by: DecidedBy::Policy,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use futures::executor::block_on;
    use sisifus_core::ToolCallId;

    use super::*;

    pub(crate) fn allows(policy: &dyn PermissionPolicy, name: &str) -> bool {
        let call = ToolCall {
            id: ToolCallId::new("1"),
            name: name.into(),
            arguments: serde_json::Value::Null,
        };
        matches!(
            block_on(policy.decide(&call)),
            PermissionDecision::Allow { .. }
        )
    }

    #[test]
    fn deny_all_refuses_everything() {
        assert!(!allows(&DenyAll, "echo"));
    }

    #[test]
    fn allows_granted_levels_by_exact_name_only() {
        let policy = ToolPolicy::with_grants([("echo", Access::Pure)], &[Access::Pure]);
        assert!(allows(&policy, "echo"));
        assert!(!allows(&policy, "Echo"));
        assert!(!allows(&policy, "echo "));
        assert!(!allows(&policy, ""));
        assert!(!allows(&policy, "shell"));
    }

    #[test]
    fn denies_a_level_that_is_not_granted() {
        let levels = [("echo", Access::Pure), ("read_file", Access::ReadProject)];
        let policy = ToolPolicy::with_grants(levels, &[Access::Pure]);
        assert!(allows(&policy, "echo"));
        assert!(!allows(&policy, "read_file"));
        assert!(!allows(&ToolPolicy::with_grants(levels, &[]), "echo"));
    }

    #[test]
    fn never_grants_writing() {
        assert!(!ToolPolicy::new([]).grants(Access::WriteProject));
    }

    #[test]
    fn grants_pure_and_reading_the_project_by_default() {
        let policy = ToolPolicy::new([]);
        assert!(policy.grants(Access::Pure));
        assert!(policy.grants(Access::ReadProject));
    }

    mod asking {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        };

        use futures::future::BoxFuture;
        use schemars::JsonSchema;
        use serde::Deserialize;
        use serde_json::{Value, json};
        use sisifus_core::{
            ModelCapabilities, Provider, ProviderEvent, ProviderRequest, ProviderStream, Session,
            SessionEvent, SessionId, ToolCall, ToolCallId, ToolError, ToolOutcome, ToolSet,
            TurnOutcome,
        };
        use tokio_util::sync::CancellationToken;

        use super::super::*;
        use crate::{
            approval::{Approval, Approver, Proposal, ProposalLine},
            build_policy,
            conformance::{block_on, runtime},
            contract::{BuiltinTool, Proposes, ReadProject, Shared, ToolContext, WriteProject},
            files::ProjectFiles,
            fixture::Fixture,
            limits::Limits,
            registry::ToolRegistry,
            tools::register_all,
        };

        /// A writing tool for tests: proposes to create `note.txt` with the text, and cannot
        /// describe the text `fail`.
        #[derive(Clone)]
        struct Note;

        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct NoteArguments {
            /// The text of the note.
            text: String,
        }

        impl BuiltinTool for Note {
            const NAME: &'static str = "write_note";
            const DESCRIPTION: &'static str = "Writes a note, for tests.";
            type Level = WriteProject;
            type Arguments = NoteArguments;
            const EXAMPLES: &'static [&'static str] = &[r#"{"text": "hi"}"#];

            async fn run(
                &self,
                arguments: NoteArguments,
                context: &ToolContext<WriteProject>,
            ) -> Result<String, ToolError> {
                let created = context
                    .writing(move |writer, cancel| {
                        Ok(writer.create("note.txt", &arguments.text, cancel)?)
                    })
                    .await?;
                Ok(format!("Created {}", created.path))
            }
        }

        impl Proposes for Note {
            async fn propose(
                &self,
                arguments: &NoteArguments,
                context: &ToolContext<ReadProject>,
            ) -> Result<Proposal, ToolError> {
                let text = arguments.text.clone();
                context
                    .blocking(move |_, _| {
                        if text == "fail" {
                            return Err(ToolError::ExecutionFailed(
                                "cannot describe this note".into(),
                            ));
                        }
                        Ok(Proposal::new("note.txt", "Create note.txt", "", &text))
                    })
                    .await
            }
        }

        /// Answers every question the same way, and records them.
        struct Scripted {
            answer: Approval,
            asked: Mutex<Vec<(ToolCallId, Proposal)>>,
        }

        impl Scripted {
            fn new(answer: Approval) -> Arc<Self> {
                Arc::new(Self {
                    answer,
                    asked: Mutex::default(),
                })
            }

            fn asked(&self) -> Vec<(ToolCallId, Proposal)> {
                self.asked.lock().unwrap().clone()
            }
        }

        impl Approver for Scripted {
            fn ask<'a>(
                &'a self,
                call: &'a ToolCall,
                proposal: Proposal,
            ) -> BoxFuture<'a, Approval> {
                self.asked.lock().unwrap().push((call.id.clone(), proposal));
                Box::pin(std::future::ready(self.answer))
            }
        }

        /// Every built-in tool and `Note`, on the fixture, with the policy that `toolbox`
        /// would build.
        fn toolbox(
            fixture: &Fixture,
            limits: Limits,
            project: bool,
            approver: Option<Arc<dyn Approver>>,
        ) -> (ToolRegistry, ToolPolicy) {
            let environment = fixture.environment(limits.clone()).unwrap();
            let files = project.then(|| {
                ProjectFiles::new(
                    environment.project.unwrap(),
                    &environment.protected,
                    false,
                    limits.clone(),
                )
            });
            let mut registry = ToolRegistry::new(Shared::new(limits, files), approver.is_some());
            register_all(&mut registry).unwrap();
            registry.add_writing(Note).unwrap();
            let policy = build_policy(&registry, approver);
            (registry, policy)
        }

        fn decide(policy: &ToolPolicy, name: &str, arguments: Value) -> PermissionDecision {
            let call = ToolCall {
                id: ToolCallId::new("call-1"),
                name: name.into(),
                arguments,
            };
            block_on(policy.decide(&call))
        }

        fn denied_by(decision: &PermissionDecision) -> (&str, DecidedBy) {
            match decision {
                PermissionDecision::Deny { reason, by } => (reason, *by),
                PermissionDecision::Allow { .. } => panic!("allowed"),
            }
        }

        #[test]
        fn each_call_is_decided_by_the_right_party() {
            let fixture = Fixture::new().unwrap();
            let allows = Scripted::new(Approval::Allow);
            let (_registry, policy) =
                toolbox(&fixture, Limits::default(), true, Some(allows.clone()));
            let by_policy = PermissionDecision::Allow {
                by: DecidedBy::Policy,
            };
            assert_eq!(decide(&policy, "echo", json!({"text": "x"})), by_policy);
            assert_eq!(
                decide(&policy, "read_file", json!({"path": "x"})),
                by_policy
            );

            let decision = decide(&policy, "write_note", json!({"text": 5}));
            let (reason, by) = denied_by(&decision);
            assert!(reason.starts_with("invalid arguments"), "{reason}");
            assert_eq!(by, DecidedBy::Policy);
            assert!(allows.asked().is_empty());

            let decision = decide(&policy, "unknown", json!({}));
            assert_eq!(
                denied_by(&decision),
                (
                    "the tool `unknown` is not allowed in this session",
                    DecidedBy::Policy
                )
            );

            assert_eq!(
                decide(&policy, "write_note", json!({"text": "hi"})),
                PermissionDecision::Allow {
                    by: DecidedBy::User
                }
            );
            let asked = allows.asked();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, ToolCallId::new("call-1"));
            assert_eq!(asked[0].1.lines, [ProposalLine::Added("hi".into())]);

            let refuses = Scripted::new(Approval::Refuse);
            let (_registry, policy) = toolbox(&fixture, Limits::default(), true, Some(refuses));
            let decision = decide(&policy, "write_note", json!({"text": "hi"}));
            assert_eq!(
                denied_by(&decision),
                (
                    "the user refused this change. Ask them what to do instead of trying again.",
                    DecidedBy::User
                )
            );
        }

        #[test]
        fn a_change_that_cannot_be_described_is_refused_without_asking() {
            let fixture = Fixture::new().unwrap();
            let approver = Scripted::new(Approval::Allow);
            let (_registry, policy) =
                toolbox(&fixture, Limits::default(), true, Some(approver.clone()));
            let decision = decide(&policy, "write_note", json!({"text": "fail"}));
            assert_eq!(
                denied_by(&decision),
                ("cannot describe this note", DecidedBy::Policy)
            );
            assert!(approver.asked().is_empty());
        }

        #[test]
        fn a_proposal_over_the_limit_is_refused_without_asking() {
            let fixture = Fixture::new().unwrap();
            let approver = Scripted::new(Approval::Allow);
            let limits = Limits {
                proposal_bytes: 4,
                ..Limits::default()
            };
            let (_registry, policy) = toolbox(&fixture, limits, true, Some(approver.clone()));
            let decision = decide(&policy, "write_note", json!({"text": "12345"}));
            let (reason, by) = denied_by(&decision);
            assert!(reason.contains("larger than 4 bytes"), "{reason}");
            assert_eq!(by, DecidedBy::Policy);
            assert!(approver.asked().is_empty());
            // At the limit, the user is asked.
            let decision = decide(&policy, "write_note", json!({"text": "1234"}));
            assert_eq!(
                decision,
                PermissionDecision::Allow {
                    by: DecidedBy::User
                }
            );
        }

        #[test]
        fn writing_tools_need_a_project_and_an_approver() {
            let fixture = Fixture::new().unwrap();
            let offered = |registry: &ToolRegistry| {
                registry
                    .specs()
                    .iter()
                    .any(|spec| spec.name == "write_note")
            };
            let approver: Arc<dyn Approver> = Scripted::new(Approval::Allow);
            let (registry, policy) =
                toolbox(&fixture, Limits::default(), true, Some(approver.clone()));
            assert!(offered(&registry));
            assert!(policy.proposers.contains_key("write_note"));

            let (registry, policy) = toolbox(&fixture, Limits::default(), true, None);
            assert!(!offered(&registry));
            let decision = decide(&policy, "write_note", json!({"text": "hi"}));
            let (reason, _) = denied_by(&decision);
            assert!(reason.contains("not allowed"), "{reason}");

            let (registry, _) = toolbox(&fixture, Limits::default(), false, Some(approver));
            assert!(!offered(&registry));
        }

        #[test]
        fn a_writing_tool_cannot_be_added_without_its_proposal() {
            let mut registry = ToolRegistry::new(Shared::default(), true);
            assert_eq!(
                registry.add(Note),
                Err(crate::ToolboxError::NoProposal("write_note".into()))
            );
        }

        /// Asks for one call to `write_note`, then answers with text.
        #[derive(Default)]
        struct OneCall {
            replies: AtomicUsize,
        }

        impl Provider for OneCall {
            fn stream(&self, _request: ProviderRequest) -> ProviderStream {
                let first = self.replies.fetch_add(1, Ordering::SeqCst) == 0;
                let reply = if first {
                    ProviderEvent::ToolCall(ToolCall {
                        id: ToolCallId::new("call-1"),
                        name: "write_note".into(),
                        arguments: json!({"text": "hi"}),
                    })
                } else {
                    ProviderEvent::TextDelta("done".into())
                };
                Box::pin(futures::stream::iter([
                    Ok(reply),
                    Ok(ProviderEvent::Completed),
                ]))
            }

            fn capabilities(&self) -> BoxFuture<'_, ModelCapabilities> {
                Box::pin(std::future::ready(ModelCapabilities::default()))
            }
        }

        /// Cancels the turn when it is asked, and never answers. Records when its question is
        /// dropped.
        struct Walks {
            cancel: CancellationToken,
            dropped: Arc<AtomicBool>,
        }

        struct SetOnDrop(Arc<AtomicBool>);

        impl Drop for SetOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        impl Approver for Walks {
            fn ask<'a>(
                &'a self,
                _call: &'a ToolCall,
                _proposal: Proposal,
            ) -> BoxFuture<'a, Approval> {
                let guard = SetOnDrop(Arc::clone(&self.dropped));
                self.cancel.cancel();
                Box::pin(async move {
                    let _guard = guard;
                    std::future::pending().await
                })
            }
        }

        #[test]
        fn a_question_dropped_by_cancellation_ends_the_call_as_cancelled() {
            let fixture = Fixture::new().unwrap();
            let cancel = CancellationToken::new();
            let dropped = Arc::new(AtomicBool::new(false));
            let approver = Arc::new(Walks {
                cancel: cancel.clone(),
                dropped: Arc::clone(&dropped),
            });
            let (registry, policy) = toolbox(&fixture, Limits::default(), true, Some(approver));
            let mut session = Session::new(
                SessionId::new("test"),
                Arc::new(OneCall::default()),
                Arc::new(registry),
                Arc::new(policy),
                String::new(),
            );
            let mut events = Vec::new();
            let outcome = runtime()
                .block_on(session.run_turn("write".into(), &cancel, &mut events))
                .unwrap();

            assert_eq!(outcome, TurnOutcome::Cancelled);
            assert!(dropped.load(Ordering::SeqCst));
            assert!(events.iter().any(|event| matches!(
                event,
                SessionEvent::ToolResult {
                    outcome: ToolOutcome::Cancelled,
                    ..
                }
            )));
            // No decision, so the tool never ran.
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, SessionEvent::ToolCallDecision { .. }))
            );
        }
    }
}
