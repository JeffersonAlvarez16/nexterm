//! I/O-free authorization for authenticated agent requests in the NexTerm backend.
//!
//! The caller must resolve the policy from the authenticated identity and use the exact
//! authorized request for approval and execution. This module neither authenticates
//! clients nor determines whether a profile currently has a connected SSH session.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentPolicy {
    pub agent_id: String,
    pub enabled: bool,
    pub hosts: Vec<HostGrant>,
    pub command_allowlist: Vec<CommandRule>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostGrant {
    pub profile_id: String,
    /// The backend must set this for production and unclassified profiles.
    pub protected: bool,
}

/// A trusted, user-configured rule for plain shell words, not a shell sandbox.
/// Prefix rules allow arbitrary plain argument tokens, including flags. Only use a
/// prefix when the executable's argument semantics are safe for that scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommandRule {
    Exact(String),
    /// A literal command prefix followed by a standalone `*` (one or more arguments).
    Prefix(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentRequest {
    ListHosts,
    RunCommand { profile_id: String, command: String },
    ListDir { profile_id: String, path: String },
    ReadFile { profile_id: String, path: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    NeedsApproval,
    Deny { reason: DenyReason },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DenyReason {
    AgentDisabled,
    HostNotGranted,
    ProtectedHost,
    InvalidPath(PathError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathError {
    Empty,
    ContainsNul,
}

/// Authorize a request using the current policy. Non-protected SFTP reads are
/// allowed without a command rule: they pass literal paths to SFTP, not a shell.
pub fn decide(policy: &AgentPolicy, request: &AgentRequest) -> Decision {
    if !policy.enabled {
        return Decision::Deny {
            reason: DenyReason::AgentDisabled,
        };
    }

    match request {
        AgentRequest::ListHosts => Decision::Allow,
        AgentRequest::RunCommand {
            profile_id,
            command,
        } => on_granted_host(policy, profile_id, |protected| {
            if protected {
                Decision::Deny {
                    reason: DenyReason::ProtectedHost,
                }
            } else if allowed_command(command, &policy.command_allowlist) {
                Decision::Allow
            } else {
                Decision::NeedsApproval
            }
        }),
        AgentRequest::ListDir { profile_id, path }
        | AgentRequest::ReadFile { profile_id, path } => {
            on_granted_host(policy, profile_id, |protected| match validate_path(path) {
                Err(error) => Decision::Deny {
                    reason: DenyReason::InvalidPath(error),
                },
                Ok(()) if protected => Decision::NeedsApproval,
                Ok(()) => Decision::Allow,
            })
        }
    }
}

fn matching_grants<'a>(
    policy: &'a AgentPolicy,
    profile_id: &'a str,
) -> impl Iterator<Item = &'a HostGrant> {
    policy
        .hosts
        .iter()
        .filter(move |grant| grant.profile_id == profile_id)
}

fn on_granted_host(
    policy: &AgentPolicy,
    profile_id: &str,
    decide: impl FnOnce(bool) -> Decision,
) -> Decision {
    let mut grants = matching_grants(policy, profile_id);
    match grants.next() {
        None => Decision::Deny {
            reason: DenyReason::HostNotGranted,
        },
        // Conflicting grants cannot downgrade a protected profile.
        Some(first) => decide(first.protected || grants.any(|grant| grant.protected)),
    }
}

/// Return only granted profile IDs from the caller's connected list, in input order.
pub fn visible_hosts<'a>(policy: &AgentPolicy, connected: &'a [impl AsRef<str>]) -> Vec<&'a str> {
    connected
        .iter()
        .map(AsRef::as_ref)
        .filter(|profile_id| policy.enabled && matching_grants(policy, profile_id).next().is_some())
        .collect()
}

/// Split only shell spaces and tabs. Everything else is part of a word and
/// must pass the literal byte allowlist; no quoting or unescaping takes place.
fn words(input: &str) -> impl Iterator<Item = &str> {
    input.split([' ', '\t']).filter(|word| !word.is_empty())
}

fn is_plain_word(word: &str) -> bool {
    // In shells like zsh a leading '=' can expand to an executable path.
    !word.starts_with('=')
        && word
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._/:=@%+,-".contains(&byte))
}

fn allowed_command(command: &str, rules: &[CommandRule]) -> bool {
    let tokens: Vec<_> = words(command).collect();
    let Some(&head) = tokens.first() else {
        return false;
    };
    // An assignment or shell keyword in command position is not a literal executable.
    if head.contains('=')
        || matches!(
            head,
            "case"
                | "coproc"
                | "do"
                | "done"
                | "elif"
                | "else"
                | "end"
                | "esac"
                | "fi"
                | "for"
                | "foreach"
                | "function"
                | "if"
                | "in"
                | "repeat"
                | "select"
                | "then"
                | "time"
                | "until"
                | "while"
        )
        || !tokens.iter().all(|word| is_plain_word(word))
    {
        return false;
    }

    // Rules can only match words already validated above, so malformed rules
    // cannot turn shell syntax into a permitted command.
    rules.iter().any(|rule| match rule {
        CommandRule::Exact(pattern) => words(pattern).eq(tokens.iter().copied()),
        CommandRule::Prefix(pattern) => {
            let pattern: Vec<_> = words(pattern).collect();
            match pattern.split_last() {
                Some((&"*", prefix)) => {
                    !prefix.is_empty() && tokens.len() > prefix.len() && tokens.starts_with(prefix)
                }
                _ => false,
            }
        }
    })
}

/// Validate a literal remote SFTP path. The remote account's permissions apply;
/// this check does not confine the path or resolve links.
pub fn validate_path(path: &str) -> Result<(), PathError> {
    if path.is_empty() {
        return Err(PathError::Empty);
    }
    if path.contains('\0') {
        return Err(PathError::ContainsNul);
    }
    Ok(())
}

/// Collapse redundant slashes for display, retaining `.` and `..` segments.
/// Do not substitute this label for the exact request in approvals or execution.
/// Render it as untrusted text (including any control characters in the input).
pub fn normalize_path_for_display(path: &str) -> Result<String, PathError> {
    validate_path(path)?;
    let mut normalized = String::with_capacity(path.len());
    if path.starts_with('/') {
        normalized.push('/');
    }
    for component in path.split('/').filter(|component| !component.is_empty()) {
        if !normalized.is_empty() && !normalized.ends_with('/') {
            normalized.push('/');
        }
        normalized.push_str(component);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> AgentPolicy {
        AgentPolicy {
            agent_id: "sample-agent".into(),
            enabled: true,
            hosts: vec![
                HostGrant {
                    profile_id: "dev".into(),
                    protected: false,
                },
                HostGrant {
                    profile_id: "prod".into(),
                    protected: true,
                },
                HostGrant {
                    profile_id: "not-connected".into(),
                    protected: false,
                },
            ],
            command_allowlist: vec![
                CommandRule::Exact("git status".into()),
                CommandRule::Exact("df -h".into()),
                CommandRule::Exact("tail -n 100 /var/log/app.log".into()),
                CommandRule::Prefix("systemctl status *".into()),
            ],
        }
    }

    fn run(profile_id: &str, command: &str) -> AgentRequest {
        AgentRequest::RunCommand {
            profile_id: profile_id.into(),
            command: command.into(),
        }
    }

    fn read_requests(profile_id: &str, path: &str) -> [AgentRequest; 2] {
        [
            AgentRequest::ListDir {
                profile_id: profile_id.into(),
                path: path.into(),
            },
            AgentRequest::ReadFile {
                profile_id: profile_id.into(),
                path: path.into(),
            },
        ]
    }

    #[test]
    fn decision_matrix() {
        use Decision::{Allow, Deny, NeedsApproval};
        let mut policy = policy();
        assert_eq!(decide(&policy, &AgentRequest::ListHosts), Allow);

        let not_granted = Deny {
            reason: DenyReason::HostNotGranted,
        };
        let protected = Deny {
            reason: DenyReason::ProtectedHost,
        };
        for (profile_id, matched, unmatched, read) in [
            ("unknown", not_granted, not_granted, not_granted),
            ("prod", protected, protected, NeedsApproval),
            ("dev", Allow, NeedsApproval, Allow),
        ] {
            assert_eq!(decide(&policy, &run(profile_id, "git status")), matched);
            assert_eq!(decide(&policy, &run(profile_id, "git diff")), unmatched);
            for request in read_requests(profile_id, "../data file;literal") {
                assert_eq!(decide(&policy, &request), read, "{request:?}");
            }
        }

        policy.enabled = false;
        let disabled = Deny {
            reason: DenyReason::AgentDisabled,
        };
        assert_eq!(decide(&policy, &AgentRequest::ListHosts), disabled);
        for profile_id in ["unknown", "prod", "dev"] {
            assert_eq!(decide(&policy, &run(profile_id, "git status")), disabled);
            assert_eq!(decide(&policy, &run(profile_id, "git diff")), disabled);
            for request in read_requests(profile_id, "/data") {
                assert_eq!(decide(&policy, &request), disabled, "{request:?}");
            }
        }
    }

    #[test]
    fn an_enabled_policy_with_no_grants_lists_no_hosts_and_grants_no_operations() {
        let mut policy = policy();
        policy.hosts.clear();
        assert_eq!(decide(&policy, &AgentRequest::ListHosts), Decision::Allow);
        assert!(visible_hosts(&policy, &["dev", "prod"]).is_empty());
        for request in [run("dev", "git status")]
            .into_iter()
            .chain(read_requests("dev", "/"))
        {
            assert_eq!(
                decide(&policy, &request),
                Decision::Deny {
                    reason: DenyReason::HostNotGranted,
                }
            );
        }
        assert!(!AgentPolicy::default().enabled);
    }

    #[test]
    fn visible_hosts_are_connected_and_explicitly_granted() {
        let mut policy = policy();
        let connected = ["unknown", "prod", "dev", "DEV"].map(String::from);
        assert_eq!(visible_hosts(&policy, &connected), ["prod", "dev"]);
        policy.enabled = false;
        assert!(visible_hosts(&policy, &connected).is_empty());
    }

    #[test]
    fn a_duplicate_grant_cannot_override_protection() {
        let mut policy = policy();
        policy.hosts.insert(
            0,
            HostGrant {
                profile_id: "prod".into(),
                protected: false,
            },
        );
        assert_eq!(
            decide(&policy, &run("prod", "git status")),
            Decision::Deny {
                reason: DenyReason::ProtectedHost,
            }
        );
        for request in read_requests("prod", "/") {
            assert_eq!(decide(&policy, &request), Decision::NeedsApproval);
        }
    }

    #[test]
    fn plain_commands_match_entire_tokens() {
        let policy = policy();
        for command in [
            "git status",
            " git\tstatus  ",
            "df -h",
            "tail -n 100 /var/log/app.log",
            "systemctl status app.service",
            "systemctl status app@blue_1.service /srv/a-b:log+2,3%4 x=y",
        ] {
            assert_eq!(
                decide(&policy, &run("dev", command)),
                Decision::Allow,
                "{command:?}"
            );
        }
        for command in [
            "git statusx",
            "git status --short",
            "gitstatus",
            "Git status",
            "tail -n 101 /var/log/app.log",
            "tail -n 100 /var/log/app.log.bak",
            "systemctl status",
            "systemctl statusx app.service",
            "systemctl start app.service",
            "",
            " \t ",
        ] {
            assert_eq!(
                decide(&policy, &run("dev", command)),
                Decision::NeedsApproval,
                "{command:?}"
            );
        }
    }

    #[test]
    fn shell_syntax_cannot_bypass_either_rule_kind() {
        let policy = policy();
        for prefix in ["git status", "systemctl status app.service"] {
            for suffix in [
                "; echo marker",
                " && echo marker",
                " || echo marker",
                " | echo marker",
                " `echo marker`",
                " $(echo marker)",
                " ${VALUE}",
                " $VALUE",
                " >/tmp/marker",
                " </tmp/marker",
                " >>/tmp/marker",
                " 2>&1",
                "\necho marker",
                "\recho marker",
                "\r\necho marker",
                " &",
                " *",
                " a?b",
                " [ab]",
                " [ab",
                r" a\ b",
                " \\\ncontinued",
                " 'two words'",
                " \"two words\"",
                " 'unclosed",
                " \"unclosed",
                " \"\"",
                "\0",
                " # comment",
                " ~(marker)",
                " ~root",
                " {one,two}",
                " (marker)",
                " !marker",
                " =marker",
                "\u{b}extra",
                "\u{c}extra",
                "\u{a0}extra",
            ] {
                let command = format!("{prefix}{suffix}");
                assert_eq!(
                    decide(&policy, &run("dev", &command)),
                    Decision::NeedsApproval,
                    "{command:?}"
                );
            }
        }
        for command in [
            "FOO=1 git status",
            "FOO=1 systemctl status app.service",
            "'git' status",
            "git \"status\"",
            "git sta''tus",
            "git sta\"tus\"",
            r"g\it status",
            r"git stat\us",
            "gіt status",
            "git\u{a0}status",
        ] {
            assert_eq!(
                decide(&policy, &run("dev", command)),
                Decision::NeedsApproval,
                "{command:?}"
            );
        }
    }

    #[test]
    fn malformed_rules_cannot_authorize_matching_requests() {
        let mut policy = policy();
        for (rule, command) in [
            (CommandRule::Exact("FOO=1 ls".into()), "FOO=1 ls"),
            (CommandRule::Exact("git 'status'".into()), "git 'status'"),
            (
                CommandRule::Exact("git status; echo marker".into()),
                "git status; echo marker",
            ),
            (CommandRule::Exact("git *".into()), "git *"),
            (CommandRule::Prefix("FOO=1 ls *".into()), "FOO=1 ls /tmp"),
            (
                CommandRule::Prefix("systemctl status*".into()),
                "systemctl status app.service",
            ),
            (
                CommandRule::Prefix("systemctl status".into()),
                "systemctl status app.service",
            ),
            (
                CommandRule::Prefix("systemctl * status *".into()),
                "systemctl example status app.service",
            ),
            (CommandRule::Prefix("*".into()), "git status"),
            (CommandRule::Prefix("time *".into()), "time git status"),
        ] {
            policy.command_allowlist = vec![rule];
            assert_eq!(
                decide(&policy, &run("dev", command)),
                Decision::NeedsApproval,
                "{command:?}"
            );
        }
    }

    #[test]
    fn invalid_paths_are_denied_even_on_readable_hosts() {
        let policy = policy();
        for (path, error) in [("", PathError::Empty), ("/a\0b", PathError::ContainsNul)] {
            assert_eq!(validate_path(path), Err(error));
            assert_eq!(normalize_path_for_display(path), Err(error));
            for profile_id in ["prod", "dev"] {
                for request in read_requests(profile_id, path) {
                    assert_eq!(
                        decide(&policy, &request),
                        Decision::Deny {
                            reason: DenyReason::InvalidPath(error)
                        }
                    );
                }
            }
        }
    }

    #[test]
    fn normalization_is_display_only_and_keeps_relative_paths_and_dot_segments() {
        for (raw, expected) in [
            ("///srv//link/../file/", "/srv/link/../file"),
            ("./a//../report final", "./a/../report final"),
            ("///", "/"),
            (".", "."),
            (" ", " "),
        ] {
            assert_eq!(validate_path(raw), Ok(()));
            assert_eq!(normalize_path_for_display(raw), Ok(expected.to_owned()));
        }
    }
}
