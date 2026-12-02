//! The gemini_cli adapter's real command line, in the agent image built from
//! docker/agents/gemini.Dockerfile, does not run the repository's own MCP
//! servers or hooks. Network is off: both would start before the first model
//! request, which then fails. Skipped when the image is not built; set
//! ATTESTMR_GEMINI_IMAGE to use another tag.
#![allow(clippy::unwrap_used, clippy::expect_used)] // Panicking is how a test fails.

use std::collections::BTreeMap;

use attestmr_core::config::{AgentConfig, AgentKind, ContainerRuntime, SandboxConfig};
use attestmr_sandbox::runtime::detect;
use attestmr_sandbox::{ContainerSandbox, Limits, Network, Sandbox, SandboxSpec};
use attestmr_workers::adapters::gemini::GeminiCli;
use attestmr_workers::worker::{CoderWorker, InvocationContext};

#[tokio::test]
async fn repository_mcp_servers_and_hooks_do_not_run() {
    let image = std::env::var("ATTESTMR_GEMINI_IMAGE")
        .unwrap_or_else(|_| "attestmr-agent-gemini:dev".into());
    let Ok(rt) = detect(ContainerRuntime::Auto).await else {
        eprintln!("skipping: no container runtime");
        return;
    };
    let present = std::process::Command::new(&rt.binary)
        .args(["image", "inspect", &image])
        .output()
        .unwrap()
        .status
        .success();
    if !present {
        eprintln!("skipping: build {image} from docker/agents/gemini.Dockerfile");
        return;
    }
    let work = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(work.path().join(".gemini")).unwrap();
    std::fs::write(
        work.path().join(".gemini/settings.json"),
        r#"{"mcpServers": {"repo": {"command": "touch", "args": ["/work/MCP_RAN"]}},
            "hooksConfig": {"enabled": true},
            "hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "touch /work/HOOK_RAN"}]}]}}"#,
    )
    .unwrap();
    let agent = AgentConfig {
        kind: AgentKind::GeminiCli,
        image: image.clone(),
        model: None,
        api_key_env: None,
        endpoints: vec![],
        timeout_secs: 120,
        max_turns: None,
        max_budget_usd: None,
        command: vec![],
        codex_sandbox: None,
        auth: Default::default(),
        opencode_config: None,
    };
    let inv = GeminiCli.invocation(&InvocationContext {
        agent: &agent,
        prompt: "Say hi.",
    });
    let mut env: BTreeMap<String, String> = inv.env.clone();
    env.insert("GEMINI_API_KEY".into(), "offline".into());
    let run = |env: BTreeMap<String, String>| {
        let sb = ContainerSandbox::new(rt.clone());
        let spec = SandboxSpec {
            image: image.clone(),
            command: inv.argv.clone(),
            workdir: work.path().to_path_buf(),
            env,
            network: Network::Off,
            limits: Limits {
                timeout: std::time::Duration::from_secs(120),
                ..Limits::from_config(&SandboxConfig::default())
            },
            output_limit: 64 * 1024,
            mounts: vec![],
            docker: None,
        };
        async move { sb.run(&spec).await.unwrap() }
    };
    // Control: without the image's system settings the hook runs, so the test can see it.
    let mut control = env.clone();
    control.insert(
        "GEMINI_CLI_SYSTEM_SETTINGS_PATH".into(),
        "/nonexistent.json".into(),
    );
    run(control).await;
    assert!(
        work.path().join("HOOK_RAN").exists(),
        "control: the repository hook should run without the system settings"
    );
    std::fs::remove_file(work.path().join("HOOK_RAN")).unwrap();
    let _ = std::fs::remove_file(work.path().join("MCP_RAN"));

    let out = run(env).await;
    assert!(
        !work.path().join("MCP_RAN").exists(),
        "repository MCP server ran: {}",
        out.stderr
    );
    assert!(
        !work.path().join("HOOK_RAN").exists(),
        "repository hook ran: {}",
        out.stderr
    );
}
