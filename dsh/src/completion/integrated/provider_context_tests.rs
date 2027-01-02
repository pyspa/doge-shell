//! Real Tab and cached ghost candidates against local provider fixtures.
use super::*;
use std::{fs, os::unix::fs::PermissionsExt};
use tokio::sync::mpsc::UnboundedReceiver;

struct Fixture {
    dir: tempfile::TempDir,
    engine: IntegratedCompletionEngine,
    rx: UnboundedReceiver<()>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let env = Environment::new_synthetic();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        env.write().variable_state.paths = vec![bin.display().to_string()];
        env.write()
            .set_shell_var("DOGESH_COMPLETION_FISH_FALLBACK".into(), "off".into());
        let mut engine = IntegratedCompletionEngine::new(env);
        engine.loader = Some(JsonCompletionLoader::with_dirs(Vec::new()));
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        engine.set_notifier(tx);
        Self { dir, engine, rx }
    }

    fn script(&self, name: &str, script: &str) {
        let path = self.dir.path().join("bin").join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    async fn check(&mut self, input: &str, expected: &[&str]) {
        let cwd = self.dir.path();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let cursor = input.find('¦').unwrap_or(input.len());
        let input = input.replace('¦', "");
        let result = loop {
            let generation = self.engine.dynamic.refresh_generation();
            let result = self.engine.complete(&input, cursor, cwd, 100, None).await;
            if self.engine.dynamic.has_pending_refresh()
                || result.disposition == CompletionDisposition::Pending
            {
                tokio::time::timeout_at(deadline, self.rx.recv())
                    .await
                    .unwrap()
                    .unwrap();
            } else if generation == self.engine.dynamic.refresh_generation() {
                break result;
            }
        };
        let mut actual: Vec<_> = result
            .candidates
            .iter()
            .filter(|c| c.candidate_type == CandidateType::Argument)
            .map(|c| c.text.as_str())
            .collect();
        actual.sort();
        assert_eq!(actual, expected, "{input}: {result:?}");
        if cursor == input.len() {
            let ghost = self.engine.ghost_completion(&input, cursor, cwd, None);
            if expected.is_empty() {
                assert_eq!(ghost, None, "{input}");
            } else if let [only] = expected {
                let (prefix, typed) = input.rsplit_once(' ').unwrap();
                if only.starts_with(typed) && typed != *only {
                    assert_eq!(ghost, Some(format!("{prefix} {only}")), "{input}");
                }
            }
        }
    }
}

const KUBE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> calls
ctx=default ns=default
case "$*" in *"get get "*|*" get -o "*) exit 1;; esac
while [ $# -gt 0 ]; do
  case "$1" in
    --context) shift; ctx=$1 ;;
    --kubeconfig) shift; ctx="$ctx-$1" ;;
    -n|--namespace) shift; ns=$1 ;;
    api-resources) echo pods; exit ;;
  esac
  shift
done
printf 'app-%s-%s\n' "$ctx" "$ns"
"#;

#[tokio::test]
async fn provider_context_kubectl_scopes_candidates_and_cache() {
    let mut fixture = Fixture::new();
    fixture.script("kubectl", KUBE);
    for (input, expected) in [
        ("kubectl logs -c svc app", "app-default-default"),
        ("kubectl logs -f --tail 5 app", "app-default-default"),
        ("kubectl exec -it -c svc app", "app-default-default"),
        ("kubectl get -- pods app", "app-default-default"),
        (
            "kubectl get pods -A --all-namespaces=false -n blue app",
            "app-default-blue",
        ),
        ("kubectl get pods -n blue -A app", "app-default-default"),
        ("kubectl get pods -n blue app", "app-default-blue"),
        ("kubectl -n blue get pods app", "app-default-blue"),
        ("kubectl get pods --context dev -n blue app", "app-dev-blue"),
        ("kubectl --context dev -n blue get pods app", "app-dev-blue"),
        ("kubectl logs --context dev -n blue app", "app-dev-blue"),
        ("kubectl exec --context dev -n blue app", "app-dev-blue"),
        (
            "kubectl --context=dev get pods --namespace=blue app",
            "app-dev-blue",
        ),
        (
            r#"kubectl get pods --context "dev" -n "blue" app"#,
            "app-dev-blue",
        ),
        ("kubectl get pods -n blue -n red app", "app-default-red"),
        ("kubectl get -n blue pods/app", "pods/app-default-blue"),
        (
            "kubectl get pods --context dev --kubeconfig other -n blue app",
            "app-dev-other-blue",
        ),
        (
            "kubectl get pods -n blue app¦ --context prod",
            "app-default-blue",
        ),
        ("kubectl get pods -n 2>log blue app", "app-default-blue"),
        (
            "kubectl get pods --context prod -n blue app",
            "app-prod-blue",
        ),
        ("kubectl get pods --context dev -n blue app", "app-dev-blue"),
    ] {
        fixture.check(input, &[expected]).await;
    }
    let calls = fs::read_to_string(fixture.dir.path().join("calls")).unwrap();
    assert!(
        !calls.lines().any(|line| line.contains("get get ")),
        "{calls}"
    );
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("pods")
                && line.contains("--context dev")
                && !line.contains("kubeconfig"))
            .count(),
        1,
        "{calls}"
    );
}

#[tokio::test]
async fn provider_context_kubectl_stops_after_pod() {
    let mut fixture = Fixture::new();
    fixture.script("kubectl", KUBE);
    fixture.check("kubectl exec app-a -- app", &[]).await;
    fixture.check("kubectl logs app-a app", &[]).await;
    assert!(!fixture.dir.path().join("calls").exists());
}

#[tokio::test]
async fn provider_context_docker_stops_after_container_or_image() {
    let mut fixture = Fixture::new();
    fixture.script(
        "docker",
        "#!/bin/sh\ncase \"$1\" in ps) echo app-container;; images) echo app-image:latest;; esac\n",
    );
    for input in [
        "docker exec app",
        "docker exec --env-file dev.env app",
        "docker logs -f app",
        "docker logs -t app",
        "docker logs --details app",
        "docker logs --unknown-flag app",
        "docker logs --tail 2 app",
        "docker attach --detach-keys ctrl-a app",
    ] {
        fixture.check(input, &["app-container"]).await;
    }
    for input in [
        "docker run --env-file dev.env app",
        "docker run --privileged app",
        "docker push --platform linux/amd64 app",
    ] {
        fixture.check(input, &["app-image:latest"]).await;
    }
    fixture
        .check("docker exec -w /tmp app", &["app-container"])
        .await;
    fixture
        .check("docker run --name demo app", &["app-image:latest"])
        .await;
    fixture.check("docker run app", &["app-image:latest"]).await;
    for input in [
        "docker logs --tail 2 app-container app",
        "docker logs --details app-container app",
        "docker run --privileged app-image:latest app",
        "docker run --unknown-flag app-image:latest app",
        "docker run --env-file dev.env app-image:latest app",
        "docker exec app-container app",
        "docker exec -it app-container app",
        "docker run app-image:latest app",
    ] {
        fixture.check(input, &[]).await;
    }
    fixture
        .check("docker stop other app", &["app-container"])
        .await;
}

#[tokio::test]
async fn provider_context_compose_multiple_files_and_service_positions() {
    let mut fixture = Fixture::new();
    for (input, visible) in [
        ("docker compose --fi", true),
        ("docker compose up --fi", false),
    ] {
        let result = fixture
            .engine
            .complete(input, input.len(), fixture.dir.path(), 100, None)
            .await;
        assert_eq!(
            result.candidates.iter().any(|c| c.text == "--file"),
            visible,
            "{input}: {result:?}"
        );
    }
    for (file, services) in [
        (
            "compose.yaml",
            "  api:\n    image: test\n  web:\n    image: test",
        ),
        (
            "dev config.yml",
            "  worker:\n    image: test\n  api:\n    image: test",
        ),
    ] {
        fs::write(
            fixture.dir.path().join(file),
            format!("services:\n{services}\n"),
        )
        .unwrap();
    }
    for (input, expected) in [
        ("docker compose up api we", "web"),
        ("docker compose -f compose.yaml logs -f ap", "api"),
        ("docker compose -f 'dev config.yml' up wo", "worker"),
        (
            "docker compose -f compose.yaml -f 'dev config.yml' up wo",
            "worker",
        ),
        (
            "docker compose -f compose.yaml -f 'dev config.yml' up we",
            "web",
        ),
        (
            "docker compose -f compose.yaml --file='dev config.yml' up ap",
            "api",
        ),
        (
            "docker-compose -f compose.yaml -f 'dev config.yml' up wo",
            "worker",
        ),
    ] {
        fixture.check(input, &[expected]).await;
    }
    fixture.check("docker compose exec api ap", &[]).await;
    fixture.check("docker compose run api ap", &[]).await;
    fixture
        .check(
            "docker compose -f compose.yaml up wo¦ -f 'dev config.yml'",
            &[],
        )
        .await;
}

#[tokio::test]
async fn provider_context_npm_scripts_only_in_script_slot() {
    let mut fixture = Fixture::new();
    fs::write(fixture.dir.path().join("package.json"),r#"{"scripts":{"test":"test","test:unit":"a","check:types":"tsc","build":"build","build:watch":"watch"}}"#).unwrap();
    fixture
        .check("npm run te", &["check:types", "test", "test:unit"])
        .await;
    for input in [
        "pnpm run --if-present bu",
        "pnpm run --unknown-flag bu",
        "pnpm run --parallel bu",
        "npm run --if-present bu",
    ] {
        fixture.check(input, &["build", "build:watch"]).await;
    }
    fixture.check("npm run bu", &["build", "build:watch"]).await;
    for input in [
        "pnpm run --if-present test bu",
        "pnpm run --parallel test -- bu",
        "npm run test -- bu",
        "npm run test bu",
        "pnpm run test -- bu",
    ] {
        fixture.check(input, &[]).await;
    }
}
