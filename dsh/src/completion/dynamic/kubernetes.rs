//! kubectl/helm dynamic completion: contexts, namespaces, resource types and
//! names (positional and by option), pods for `logs`/`exec`, and helm
//! releases scoped to the selected namespace/context.
use super::{
    CachePolicy, CompletionContext, DynamicCompletionProvider, EnhancedCandidate,
    collect_command_lines, completion_words, parse_non_empty_lines, runner,
};
use crate::completion::parser::ParsedCommandLine;
use std::path::Path;

pub(super) fn collect(
    collector: &super::DynamicCompletionProvider,
    request: &super::registry::DynamicProviderRequest<'_>,
) -> Option<Vec<super::EnhancedCandidate>> {
    use super::*;

    let provider = request.provider.as_str();
    let scope = request.scope;
    let parsed_command_line = request.parsed_command_line;
    let current_dir = request.current_dir;
    let cached_only = request.cache_policy.is_cached_only();
    let current_token = parsed_command_line.current_token.as_str();

    Some(match provider {
        "kubectl.context"
        | "kubectl.namespace"
        | "kubectl.resource_type"
        | "kubectl.resource_name" => {
            let invocation = KubectlInvocation::new(parsed_command_line);
            platform::collect_kubectl_declared(
                collector,
                provider,
                scope,
                parsed_command_line,
                &invocation,
                current_dir,
                cached_only,
            )
        }
        "helm.release" => collector.collect_helm_release_candidates(
            parsed_command_line,
            current_dir,
            current_token,
            cached_only,
        ),
        _ => {
            return platform::collect(
                collector,
                provider,
                parsed_command_line,
                current_dir,
                cached_only,
            );
        }
    })
}

impl DynamicCompletionProvider {
    pub(crate) fn collect_kubectl_candidates(
        &self,
        parsed_command_line: &ParsedCommandLine,
        current_dir: &Path,
        cache_policy: CachePolicy,
    ) -> Vec<EnhancedCandidate> {
        let invocation = KubectlInvocation::new(parsed_command_line);
        let Some((provider, scope)) = invocation.provider(parsed_command_line) else {
            return Vec::new();
        };
        super::platform::collect_kubectl_declared(
            self,
            provider,
            scope,
            parsed_command_line,
            &invocation,
            current_dir,
            cache_policy.is_cached_only(),
        )
    }

    fn collect_helm_release_candidates(
        &self,
        parsed_command_line: &ParsedCommandLine,
        current_dir: &Path,
        current_token: &str,
        cached_only: bool,
    ) -> Vec<EnhancedCandidate> {
        let command_path = self.resolve_command_path("helm");
        let query = helm_release_query(parsed_command_line);
        let value_kind = query.value_kind.clone();
        let current_dir = current_dir.to_path_buf();
        self.collect_cached_value_candidates(
            "helm",
            &value_kind,
            current_dir.clone(),
            current_token,
            "Helm release",
            cached_only,
            move || {
                let Some(command_path) = command_path else {
                    return Ok(Vec::new());
                };
                let command = helm_release_command(&command_path, &current_dir, &query);
                Ok(parse_non_empty_lines(&collect_command_lines(command)?))
            },
        )
    }
}

/// The same decoded prefix drives both the hand-dispatched fallback and
/// JSON providers. A global option may precede or follow the subcommand.
#[derive(Default)]
pub(super) struct KubectlInvocation {
    words: Vec<String>,
    pub namespace: Option<String>,
    pub context: Option<String>,
    pub kubeconfig: Option<String>,
    pub all_namespaces: bool,
}

impl KubectlInvocation {
    fn new(parsed: &ParsedCommandLine) -> Self {
        let mut result = Self::default();
        let mut words = super::invocation_prefix(parsed)
            .into_iter()
            .map(crate::completion::shell_path::decode_literal_word);
        while let Some(word) = words.next() {
            if word == "--" {
                result.words.extend(words);
                break;
            }
            if !word.starts_with('-') {
                result.words.push(word);
                continue;
            }
            if word == "-f" && result.words.first().is_some_and(|cmd| cmd == "logs") {
                continue;
            }
            match word.as_str() {
                "-A" | "--all-namespaces" | "-A=true" | "--all-namespaces=true" => {
                    result.all_namespaces = true;
                    continue;
                }
                "-A=false" | "--all-namespaces=false" => {
                    result.all_namespaces = false;
                    continue;
                }
                _ => {}
            }
            let (name, value) = if let Some((name, value)) = word.split_once('=') {
                (name, value.to_owned())
            } else if option_takes_value(&word) {
                let Some(value) = words.next() else {
                    break;
                };
                (word.as_str(), value)
            } else if let Some(value) = word.strip_prefix("-n") {
                ("-n", value.to_owned())
            } else {
                continue;
            };
            if value.is_empty() || value.starts_with('-') {
                continue;
            }
            match name {
                "-n" | "--namespace" => result.namespace = Some(value),
                "--context" => result.context = Some(value),
                "--kubeconfig" => result.kubeconfig = Some(value),
                _ => {}
            }
        }
        result
    }

    pub(super) fn resource(&self) -> Option<&str> {
        self.words
            .get(1)
            .map(String::as_str)
            .filter(|r| !r.contains('/'))
    }

    fn provider(&self, parsed: &ParsedCommandLine) -> Option<(&'static str, Option<&'static str>)> {
        let provider = match &parsed.completion_context {
            CompletionContext::OptionValue { option_name, .. } => match option_name.as_str() {
                "--context" => "kubectl.context",
                "-n" | "--namespace" => "kubectl.namespace",
                _ => return None,
            },
            CompletionContext::SubCommand | CompletionContext::Argument { .. } => {
                match self.words.first()?.as_str() {
                    "config" if self.words.len() == 2 && self.words[1] == "use-context" => {
                        "kubectl.context"
                    }
                    "get" | "describe" | "delete" | "edit" | "create" | "apply" => {
                        if self.words.len() == 1 {
                            "kubectl.resource_type"
                        } else {
                            "kubectl.resource_name"
                        }
                    }
                    "logs" | "exec" if self.words.len() == 1 => {
                        return Some(("kubectl.resource_name", Some("pod")));
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        Some((provider, None))
    }
}

/// Everything `helm list` needs for one namespace/context scope: the cache
/// `value_kind` (so scopes never share a cache entry) and the exact argv.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HelmReleaseQuery {
    pub(super) value_kind: String,
    pub(super) args: Vec<String>,
}

pub(super) fn helm_release_query(parsed_command_line: &ParsedCommandLine) -> HelmReleaseQuery {
    let namespace = selected_namespace(parsed_command_line);
    let kube_context = selected_helm_context(parsed_command_line);
    let mut args = vec!["list".to_string(), "--short".to_string()];
    if let Some(namespace) = namespace {
        args.push("--namespace".to_string());
        args.push(namespace.to_string());
    }
    if let Some(kube_context) = kube_context {
        args.push("--kube-context".to_string());
        args.push(kube_context.to_string());
    }
    HelmReleaseQuery {
        value_kind: format!(
            "release:{}:{}",
            namespace.unwrap_or("_"),
            kube_context.unwrap_or("_")
        ),
        args,
    }
}

pub(super) fn helm_release_command(
    command_path: &str,
    current_dir: &Path,
    query: &HelmReleaseQuery,
) -> std::process::Command {
    let mut command = runner::command(command_path);
    command.args(&query.args).current_dir(current_dir);
    command
}

pub(super) fn selected_namespace(parsed_command_line: &ParsedCommandLine) -> Option<&str> {
    selected_option_value(parsed_command_line, &["-n", "--namespace"])
}

fn selected_option_value<'a>(
    parsed_command_line: &'a ParsedCommandLine,
    option_names: &[&str],
) -> Option<&'a str> {
    let words = completion_words(parsed_command_line);
    for (index, token) in words.iter().enumerate() {
        if option_names.contains(token) {
            let Some(value) = words.get(index + 1).copied() else {
                continue;
            };
            if !value.is_empty() && !value.starts_with('-') {
                return Some(value);
            }
        }
        for option_name in option_names {
            if let Some(value) = token
                .strip_prefix(option_name)
                .and_then(|value| value.strip_prefix('='))
                .filter(|value| !value.is_empty())
            {
                return Some(value);
            }
            if *option_name == "-n"
                && let Some(value) = token.strip_prefix("-n").filter(|value| !value.is_empty())
            {
                return Some(value);
            }
        }
    }
    None
}

pub(super) fn selected_helm_context(parsed_command_line: &ParsedCommandLine) -> Option<&str> {
    let words = completion_words(parsed_command_line);
    for (index, token) in words.iter().enumerate() {
        if *token == "--kube-context" {
            let Some(value) = words.get(index + 1).copied() else {
                continue;
            };
            if !value.is_empty() && !value.starts_with('-') {
                return Some(value);
            }
        }
        if let Some(value) = token.strip_prefix("--kube-context=")
            && !value.is_empty()
        {
            return Some(value);
        }
    }
    None
}

pub(super) fn split_resource_name_token(token: &str) -> Option<(&str, &str)> {
    let (resource, name_prefix) = token.split_once('/')?;
    if resource.is_empty() {
        return None;
    }
    Some((resource, name_prefix))
}

fn option_takes_value(token: &str) -> bool {
    matches!(
        token,
        "-n" | "--namespace"
            | "--context"
            | "--kubeconfig"
            | "-o"
            | "--output"
            | "-l"
            | "--selector"
            | "--field-selector"
            | "-f"
            | "-c"
            | "--container"
            | "--tail"
            | "--since"
            | "--since-time"
            | "--limit-bytes"
            | "--pod-running-timeout"
            | "--filename"
            | "-k"
            | "--kustomize"
            | "--as"
            | "--as-group"
            | "--cluster"
            | "--server"
            | "--token"
            | "--user"
    )
}

#[cfg(test)]
mod tests {
    use super::super::{CommandValueCacheEntry, DynamicCommandCacheKey, DynamicCommandCacheKind};
    use super::*;
    use crate::completion::parser::CommandLineParser;
    use crate::environment::Environment;
    use std::path::PathBuf;
    use std::time::Instant;

    fn parsed(input: &str) -> ParsedCommandLine {
        CommandLineParser::new().parse(input, input.len())
    }

    #[test]
    fn kubectl_context_parser_keeps_resource_and_namespace_separate() {
        let input = "kubectl get pods --namespace=staging ";
        let parsed = parsed(input);

        assert_eq!(KubectlInvocation::new(&parsed).resource(), Some("pods"));
        assert_eq!(selected_namespace(&parsed), Some("staging"));
        assert_eq!(split_resource_name_token("pod/api"), Some(("pod", "api")));
    }

    #[test]
    fn helm_release_query_forwards_namespace_and_context() {
        let query = helm_release_query(&parsed("helm --kube-context prod -n apps status ap"));

        assert_eq!(query.value_kind, "release:apps:prod");
        assert_eq!(
            query.args,
            vec![
                "list",
                "--short",
                "--namespace",
                "apps",
                "--kube-context",
                "prod",
            ]
        );
    }

    #[test]
    fn helm_release_query_without_scope_lists_everything() {
        let query = helm_release_query(&parsed("helm status ap"));

        assert_eq!(query.value_kind, "release:_:_");
        assert_eq!(query.args, vec!["list", "--short"]);
    }

    #[test]
    fn helm_release_query_scopes_cache_key() {
        let kinds = [
            helm_release_query(&parsed("helm -n apps --kube-context prod status ")).value_kind,
            helm_release_query(&parsed("helm -n apps --kube-context dev status ")).value_kind,
            helm_release_query(&parsed("helm -n default --kube-context prod status ")).value_kind,
            helm_release_query(&parsed("helm status ")).value_kind,
        ];

        assert_eq!(kinds[0], "release:apps:prod");
        assert_eq!(kinds[1], "release:apps:dev");
        assert_eq!(kinds[2], "release:default:prod");
        assert_eq!(kinds[3], "release:_:_");
        let mut unique = kinds.clone().to_vec();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            kinds.len(),
            "helm release cache keys must not collide across scopes: {kinds:?}"
        );
    }

    #[test]
    fn helm_release_candidates_read_the_scoped_cache_key() {
        // Wiring check: `collect_helm_release_candidates` must look up the
        // cache under the scoped `query.value_kind`, never spawn here
        // (`cached_only`), and never leak one scope's releases into another.
        let provider = DynamicCompletionProvider::new(Environment::new());
        let scope = PathBuf::from("/tmp/dogesh-helm-key-wiring");
        provider.cache.write().commands.insert(
            DynamicCommandCacheKey {
                kind: DynamicCommandCacheKind::CommandValue {
                    command: "helm".to_string(),
                    value_kind: "release:apps:prod".to_string(),
                },
                scope_dir: scope.clone(),
            },
            CommandValueCacheEntry {
                values: vec!["api".to_string()],
                cached_at: Instant::now(),
                last_load_duration: None,
                last_error: None,
            },
        );

        let hit = provider.collect_helm_release_candidates(
            &parsed("helm --kube-context prod -n apps status ap"),
            &scope,
            "ap",
            true,
        );
        assert!(
            hit.iter().any(|candidate| candidate.text == "api"),
            "expected the apps/prod release cache entry to be served"
        );

        let miss = provider.collect_helm_release_candidates(
            &parsed("helm --kube-context dev -n apps status ap"),
            &scope,
            "ap",
            true,
        );
        assert!(
            miss.is_empty(),
            "a different context must not read the apps/prod cache entry"
        );
    }

    #[test]
    fn helm_release_command_uses_query_and_workdir() {
        let dir = std::env::temp_dir();
        let query = helm_release_query(&parsed("helm --kube-context prod -n apps status ap"));
        // A bare program name: this path is never executed here, only
        // inspected, so no OS-specific lookup is involved.
        let command = helm_release_command("helm", &dir, &query);

        assert_eq!(command.get_program(), std::ffi::OsStr::new("helm"));
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            vec![
                "list",
                "--short",
                "--namespace",
                "apps",
                "--kube-context",
                "prod",
            ]
        );
        assert_eq!(command.get_current_dir(), Some(dir.as_path()));
    }
}
