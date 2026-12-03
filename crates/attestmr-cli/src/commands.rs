use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context as _, Result};
use attestmr_core::config::CONFIG_TEMPLATE;
use attestmr_core::{CoreError, Run, RunId};
use attestmr_sandbox::egress::{self, EgressPolicy};
use time::format_description::well_known::Rfc3339;

use crate::context::Context;

pub fn init(path: &Path, force: bool, detect: Option<&Path>, out: &mut impl Write) -> Result<()> {
    if path.exists() && !force {
        bail!(
            "{} already exists; pass --force to overwrite it",
            path.display()
        );
    }
    let text = match detect {
        Some(repo) => {
            let profile = attestmr_analysis::project::detect(repo);
            print_profile(&profile, out)?;
            config_for(&profile)
        }
        None => CONFIG_TEMPLATE.to_owned(),
    };
    // A generated file must load; better to fail here than at the first run.
    attestmr_core::Config::from_toml(&text).context("the generated configuration does not load")?;
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
    writeln!(
        out,
        "Wrote {}. Check the commands above, set the provider models and API key variables, then commit it.",
        path.display()
    )?;
    Ok(())
}

fn print_profile(
    p: &attestmr_analysis::project::ProjectProfile,
    out: &mut impl Write,
) -> Result<()> {
    let langs: Vec<&str> = p
        .languages
        .iter()
        .map(|l| attestmr_core::languages::profile(*l).name)
        .collect();
    writeln!(
        out,
        "languages:  {}",
        if langs.is_empty() {
            "none found".into()
        } else {
            langs.join(", ")
        }
    )?;
    if !p.frameworks.is_empty() {
        let fws: Vec<String> = p.frameworks.iter().map(|f| f.name.to_owned()).collect();
        writeln!(out, "frameworks: {}", fws.join(", "))?;
    }
    if !p.build_tools.is_empty() {
        writeln!(out, "build:      {}", p.build_tools.join(", "))?;
    }
    for (what, cmds) in [("install", &p.install_commands), ("test", &p.test_commands)] {
        for c in cmds.iter() {
            writeln!(out, "{what:<11} {c}")?;
        }
    }
    if let Some(s) = &p.serve_command {
        writeln!(out, "serve:      {s}")?;
    }
    for c in &p.components {
        let langs: Vec<String> = c
            .profile
            .languages
            .iter()
            .map(|l| format!("{l:?}"))
            .collect();
        let fws: Vec<&str> = c.profile.frameworks.iter().map(|f| f.name).collect();
        writeln!(
            out,
            "component:  {} ({}) {} {}",
            c.name,
            c.path,
            langs.join(", "),
            fws.join(", ")
        )?;
    }
    if let Some(db) = p.database {
        writeln!(out, "database: {db}")?;
    }
    if !p.migrations.is_empty() {
        writeln!(out, "migrations: {}", p.migrations.join(", "))?;
    }
    if let Some(c) = &p.codeowners {
        writeln!(out, "owners:     {c}")?;
    }
    for n in &p.notes {
        writeln!(out, "note: {n}")?;
    }
    Ok(())
}

/// A TOML string: JSON's quoting and escapes are valid TOML basic strings.
fn toml_str(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string()
}

fn toml_list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|i| toml_str(i)).collect();
    format!("[{}]", quoted.join(", "))
}

/// The commented template with the detected project filled in.
fn config_for(p: &attestmr_analysis::project::ProjectProfile) -> String {
    let langs: Vec<String> = p
        .languages
        .iter()
        .map(|l| {
            serde_json::to_value(l)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default()
        })
        .collect();
    let mut project = String::from("[project]\n");
    let fws: Vec<&str> = p.frameworks.iter().map(|f| f.name).collect();
    project.push_str(&format!(
        "# Detected by `attestmr init`{}. Check the commands before the first run.\n",
        if fws.is_empty() {
            String::new()
        } else {
            format!(": {}", fws.join(", "))
        }
    ));
    for n in &p.notes {
        for line in textwrap_comment(n) {
            project.push_str(&line);
        }
    }
    project.push_str(&format!("languages = {}\n", toml_list(&langs)));
    project.push_str("# Commands run inside the sandbox from the repository root.\n");
    project.push_str(&format!(
        "test_commands = {}\n",
        toml_list(&p.test_commands)
    ));
    project.push_str(&format!(
        "build_commands = {}\n",
        toml_list(&p.build_commands)
    ));
    project.push_str(&format!(
        "lint_commands = {}\n",
        toml_list(&p.lint_commands)
    ));
    project.push_str("# Run with network access to [sandbox] registries only.\n");
    project.push_str(&format!(
        "install_commands = {}\n",
        toml_list(&p.install_commands)
    ));
    project.push_str("# For contracts with CLI commands or HTTP endpoints:\n");
    project.push_str("# cli_command = \"...\"\n");
    match (&p.serve_command, p.serve_port) {
        (Some(s), Some(port)) => {
            project.push_str(&format!(
                "serve_command = {}\nserve_port = {port}\n",
                toml_str(s)
            ));
        }
        _ => project.push_str("# serve_command = \"...\"\n# serve_port = 8000\n"),
    }
    // Collected across components: the sandbox setting is project-wide.
    let mut images: std::collections::BTreeSet<&String> = p.container_images.iter().collect();
    let mut env = p.env.clone();
    for c in &p.components {
        images.extend(&c.profile.container_images);
        env.extend(c.profile.env.clone());
    }
    if !images.is_empty() {
        let images: Vec<String> = images.into_iter().cloned().collect();
        project.push_str(&format!(
            "# Images the tests start through Testcontainers; any other image is refused.\ncontainer_images = {}\n",
            toml_list(&images)
        ));
    }
    if p.shared_localhost {
        project.push_str(
            "# The settings reach services on localhost; the tests, services and\n# components share one network namespace so that works unchanged.\nshared_localhost = true\n",
        );
    }
    // Black-box tests go through the gateway when there is one; the other
    // services run behind it.
    if let Some(gw) = p.components.iter().find(|c| {
        c.profile.serve_command.is_some() && {
            let n = c.name.to_ascii_lowercase();
            n.contains("gateway") || n.contains("edge") || n == "api"
        }
    }) {
        project.push_str(&format!(
            "# Black-box hidden tests call this component; the others run next to it.\nentry_component = {}\n",
            toml_str(&gw.name)
        ));
    }
    if !env.is_empty() {
        let pairs: Vec<String> = env
            .iter()
            .map(|(k, v)| format!("{k} = {}", toml_str(v)))
            .collect();
        project.push_str(&format!(
            "# Spring Boot would start the Compose file itself; the services below run instead.\nenv = {{ {} }}\n",
            pairs.join(", ")
        ));
    }
    let mut text = CONFIG_TEMPLATE.to_owned();
    if let (Some(a), Some(b)) = (
        text.find("[project]\n"),
        text.find("# Language for specs and summaries"),
    ) {
        text.replace_range(a..b, &project);
    }
    let old = "sensitive = [\"**/auth/**\", \"**/payments/**\", \"**/migrations/**\"]";
    if !p.sensitive.is_empty() {
        text = text.replace(old, &format!("sensitive = {}", toml_list(&p.sensitive)));
    }
    // New migrations are run up and down on the application's own database.
    if let (Some(db), false) = (p.database, p.migrations.is_empty()) {
        text.push_str(&format!("\n# Migrations in {} are run on a real {db} in the sandbox.\n[policy.migrations]\ndatabase = \"{db}\"\n", p.migrations.join(", ")));
        if db == "sqlserver" {
            text.push_str("# Running Microsoft's SQL Server image means accepting its licence\n# (Developer Edition terms); until then migrations get the static rules only.\naccept_license = false\n");
        }
    }
    // Network during dependency installation: the registries of the
    // languages found, and no others.
    let mut all_langs = p.languages.clone();
    for c in &p.components {
        all_langs.extend(c.profile.languages.iter().copied());
    }
    let mut hosts = attestmr_core::languages::registries_for(&all_langs);
    // Repositories the build itself declares (a vendor's Maven repository,
    // a private npm scope) are needed to install too.
    for h in &p.repository_hosts {
        if !hosts.contains(h) {
            hosts.push(h.clone());
        }
    }
    if !hosts.is_empty() {
        let marker = "# registries = [";
        if let Some(i) = text.find(marker) {
            let end = text[i..].find('\n').map_or(text.len(), |e| i + e);
            text.replace_range(i..end, &format!("registries = {}", toml_list(&hosts)));
        }
    }
    // A build that pins its Java release needs that JDK in the image.
    let java = p
        .java_version
        .or_else(|| p.components.iter().find_map(|c| c.profile.java_version));
    if let (Some(v), Some(i)) = (java, text.find("[sandbox.images]\n")) {
        let at = i + "[sandbox.images]\n".len();
        text.insert_str(
            at,
            &format!("# The build pins Java {v}.\njava = \"maven:3-eclipse-temurin-{v}\"\nkotlin = \"gradle:8-jdk{v}\"\n"),
        );
    }
    // Extensions the composer image lacks come with the PHP sandbox image.
    if !p.php_extensions.is_empty() {
        if let Some(i) = text.find("[sandbox.images]\n") {
            text.insert_str(
                i + "[sandbox.images]\n".len(),
                &format!(
                    "# composer.json requires {}, which the composer image lacks.\nphp = \"ghcr.io/neuroxyz/attestmr-sandbox-php:{}\"\n",
                    p.php_extensions.iter().map(|e| format!("ext-{e}")).collect::<Vec<_>>().join(", "),
                    env!("CARGO_PKG_VERSION")
                ),
            );
        }
    }
    // A project that requires an older Python gets that image.
    if let Some(v) = &p.python_version {
        // The full image: real projects often have a dependency that only
        // ships as source and needs a compiler, which slim images lack.
        let line = format!("# The project requires Python {v}.\npython = \"python:{v}\"");
        match text.find("\npython = \"") {
            Some(i) => {
                let end = text[i + 1..].find('\n').map_or(text.len(), |e| i + 1 + e);
                text.replace_range(i + 1..end, &line);
            }
            None => {
                if let Some(i) = text.find("[sandbox.images]\n") {
                    text.insert_str(i + "[sandbox.images]\n".len(), &format!("{line}\n"));
                }
            }
        }
    }
    for svc in &p.services {
        let env: Vec<String> = svc
            .env
            .iter()
            .map(|(k, v)| format!("{k} = {}", toml_str(v)))
            .collect();
        text.push_str(&format!(
            "\n# From the Compose file: started next to the tests on a private network.\n[[project.services]]\nname = {}\nimage = {}\nenv = {{ {} }}\n",
            toml_str(&svc.name),
            toml_str(&svc.image),
            env.join(", ")
        ));
    }
    // Tables of [project] may follow other tables; placed last so the
    // template's own [project] keys stay outside them.
    for c in &p.components {
        text.push_str(&component_toml(c));
    }
    text
}

/// A detected monorepo component as a `[[project.components]]` table. Its
/// commands run from its folder.
fn component_toml(c: &attestmr_analysis::project::DetectedComponent) -> String {
    let p = &c.profile;
    let langs: Vec<String> = p
        .languages
        .iter()
        .filter_map(|l| {
            serde_json::to_value(l)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
        })
        .collect();
    let fws: Vec<&str> = p.frameworks.iter().map(|f| f.name).collect();
    let mut t = format!(
        "\n# {}{}\n[[project.components]]\nname = {}\npath = {}\nlanguages = {}\n",
        c.path,
        if fws.is_empty() {
            String::new()
        } else {
            format!(": {}", fws.join(", "))
        },
        toml_str(&c.name),
        toml_str(&c.path),
        toml_list(&langs)
    );
    for (key, list) in [
        ("install_commands", &p.install_commands),
        ("build_commands", &p.build_commands),
        ("test_commands", &p.test_commands),
        ("lint_commands", &p.lint_commands),
    ] {
        if !list.is_empty() {
            t.push_str(&format!("{key} = {}\n", toml_list(list)));
        }
    }
    if let (Some(serve), Some(port)) = (&p.serve_command, p.serve_port) {
        t.push_str(&format!(
            "serve_command = {}\nserve_port = {port}\n",
            toml_str(serve)
        ));
    }
    t
}

fn textwrap_comment(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::from("#");
    for word in text.split_whitespace() {
        if line.len() + word.len() > 76 {
            lines.push(format!("{line}\n"));
            line = String::from("#");
        }
        line.push(' ');
        line.push_str(word);
    }
    lines.push(format!("{line}\n"));
    lines
}

fn parse_id(id: &str) -> Result<RunId> {
    id.parse()
        .with_context(|| format!("{id:?} is not a run id"))
}

pub async fn status(ctx: &Context, id: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let run = ctx.store.load_run(parse_id(id)?).await?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&run)?)?;
        return Ok(());
    }
    print_run(&run, out)
}

fn print_run(run: &Run, out: &mut impl Write) -> Result<()> {
    writeln!(out, "run      {}", run.id)?;
    writeln!(out, "status   {}", run.status)?;
    writeln!(out, "repo     {} @ {}", run.repo, run.base_ref)?;
    if let Some(spec) = &run.spec_id {
        writeln!(out, "spec     {spec}")?;
    }
    writeln!(
        out,
        "created  {}",
        run.created_at.format(&Rfc3339).unwrap_or_default()
    )?;
    writeln!(out, "cost     {}", run.cost.total)?;
    writeln!(out)?;
    writeln!(
        out,
        "{:<14} {:<18} {:>8} {:>10}",
        "STEP", "STATUS", "ATTEMPTS", "COST"
    )?;
    for step in &run.steps {
        let cost = run
            .cost
            .by_step
            .get(&step.kind)
            .copied()
            .unwrap_or_default();
        writeln!(
            out,
            "{:<14} {:<18} {:>8} {:>10}",
            step.kind,
            step.status,
            step.attempts,
            cost.to_string()
        )?;
        if let Some(err) = &step.error {
            writeln!(out, "               error: {err}")?;
        }
    }
    Ok(())
}

pub async fn resume(ctx: &Context, id: &str, yes: bool, out: &mut impl Write) -> Result<()> {
    check_budget(ctx, parse_id(id)?, yes, out).await?;
    let run = ctx.store.load_run(parse_id(id)?).await?;
    let ctx = &ctx.for_run(Path::new(&run.repo), &run.base_ref, out)?;
    let services = ctx.services().await?;
    let pipeline = ctx.pipeline(&services);
    match pipeline.resume(parse_id(id)?).await {
        Ok(run)
            if matches!(
                run.status,
                attestmr_core::RunStatus::Failed | attestmr_core::RunStatus::BudgetExceeded
            ) =>
        {
            print_run(&run, out)?;
            bail!("run {} stopped: {}", run.id, run.status)
        }
        Ok(run) => print_run(&run, out),
        Err(CoreError::NoHandler(step)) => {
            bail!("this build of attestmr cannot execute the {step} step yet; the run is unchanged and can be resumed later")
        }
        Err(e) => Err(e.into()),
    }
}

pub async fn list(ctx: &Context, limit: u32, json: bool, out: &mut impl Write) -> Result<()> {
    let runs = ctx.store.list_runs(limit).await?;
    if json {
        let items: Vec<_> = runs
            .iter()
            .map(|(id, status, created)| serde_json::json!({ "id": id.to_string(), "status": status, "created_at": created }))
            .collect();
        writeln!(out, "{}", serde_json::Value::Array(items))?;
        return Ok(());
    }
    for (id, status, created) in runs {
        writeln!(out, "{id}  {status:<18} {created}")?;
    }
    Ok(())
}

pub async fn events(
    ctx: &Context,
    id: &str,
    json: bool,
    kind: Option<&str>,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let events = match kind {
        Some(k) => ctx.store.events_of_kind(id, k).await?,
        None => ctx.store.events(id).await?,
    };
    if events.is_empty() {
        // Distinguish "no such run" from "no events of that kind".
        ctx.store.load_run(id).await?;
    }
    for e in events {
        if json {
            writeln!(out, "{}", serde_json::to_string(&e)?)?;
        } else {
            let payload = e.payload.to_string();
            let payload: String = payload.chars().take(160).collect();
            writeln!(
                out,
                "{:>5}  {}  {:<14} {:<18} {payload}",
                e.seq,
                e.created_at.format(&Rfc3339).unwrap_or_default(),
                e.step.map(|s| s.to_string()).unwrap_or_else(|| "-".into()),
                e.kind
            )?;
        }
    }
    Ok(())
}

pub async fn sandbox_proxy(listen: &str, allow: Vec<String>) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    egress::serve(listener, EgressPolicy::registries(allow)).await?;
    Ok(())
}

/// Who is acting at the CLI: `--as`, else the git identity, else the OS user.
fn local_actor(explicit: Option<String>, repo: &Path) -> String {
    if let Some(a) = explicit.filter(|a| !a.trim().is_empty()) {
        return a;
    }
    for key in ["user.email", "user.name"] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", key])
            .output();
        if let Ok(o) = out {
            let v = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            if o.status.success() && !v.is_empty() {
                return v;
            }
        }
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "local-user".into())
}

fn current_branch(repo: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    let b = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !b.is_empty() && b != "HEAD").then_some(b)
}

fn report_waiting(run: &Run, ctx: &Context, out: &mut impl Write) -> Result<()> {
    let spec = attestmr_spec::SpecDir::new(&ctx.data_dir, &run.id.to_string());
    writeln!(out, "run {} is {}", run.id, run.status)?;
    if run.status == attestmr_core::RunStatus::WaitingForHuman {
        writeln!(out, "spec: {}", spec.markdown_path().display())?;
        writeln!(out, "review it, then: attestmr spec approve {}", run.id)?;
    }
    if matches!(
        run.status,
        attestmr_core::RunStatus::Failed | attestmr_core::RunStatus::BudgetExceeded
    ) {
        for step in run
            .steps
            .iter()
            .filter(|s| s.status == attestmr_core::StepStatus::Failed)
        {
            writeln!(
                out,
                "step {} failed: {}",
                step.kind,
                step.error.as_deref().unwrap_or("unknown error")
            )?;
        }
        writeln!(out, "fix the cause, then: attestmr run resume {}", run.id)?;
    }
    if let Some(next) = run.next_step() {
        if run.status == attestmr_core::RunStatus::Running {
            writeln!(out, "next step: {} (not available in this build yet; resume later with `attestmr run resume {}`)", next.kind, run.id)?;
        }
    }
    Ok(())
}

pub async fn ingest(
    ctx: &Context,
    files: &[std::path::PathBuf],
    repo: &Path,
    base: Option<String>,
    lang: &str,
    out: &mut impl Write,
) -> Result<attestmr_core::RunId> {
    let lang: attestmr_ingest::LangOption = lang.parse().map_err(anyhow::Error::msg)?;
    let repo = repo
        .canonicalize()
        .with_context(|| format!("repository {}", repo.display()))?;
    for f in files {
        if !f.is_file() {
            bail!("{} is not a file", f.display());
        }
    }
    let base = base
        .or_else(|| current_branch(&repo))
        .unwrap_or_else(|| "main".into());
    let ctx = &ctx.for_run(&repo, &base, out)?;
    let services = ctx.services().await?;
    let pipeline = ctx.pipeline(&services);
    let run = ctx
        .store
        .create_run(attestmr_core::NewRun::new(repo.display().to_string(), base))
        .await?;
    let manifest = attestmr_ingest::store_inputs(
        &attestmr_core::RunFiles::new(&ctx.data_dir, run.id),
        files,
        lang,
    )?;
    writeln!(
        out,
        "run {} started with {} document(s)",
        run.id,
        manifest.documents.len()
    )?;
    let run = match pipeline.drive(run.id).await {
        Ok(r) => r,
        Err(CoreError::NoHandler(_)) => ctx.store.load_run(run.id).await?,
        Err(e) => return Err(e.into()),
    };
    if run.status == attestmr_core::RunStatus::Failed {
        let err = run
            .steps
            .iter()
            .find_map(|s| s.error.clone())
            .unwrap_or_default();
        bail!("run {} failed: {err}", run.id);
    }
    report_waiting(&run, ctx, out)?;
    Ok(run.id)
}

pub fn spec_show(ctx: &Context, id: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let id = parse_id(id)?;
    let dir = attestmr_spec::SpecDir::new(&ctx.data_dir, &id.to_string());
    let path = if json {
        dir.json_path()
    } else {
        dir.markdown_path()
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("no spec for run {id} at {}", path.display()))?;
    write!(out, "{text}")?;
    Ok(())
}

pub async fn spec_approve(
    ctx: &Context,
    id: &str,
    actor: Option<String>,
    accept_open_items: bool,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let actor = local_actor(actor, Path::new(&run.repo));
    let ctx = &ctx.for_run(Path::new(&run.repo), &run.base_ref, out)?;
    let services = ctx.services().await?;
    let pipeline = ctx.pipeline(&services);
    let run = attestmr_ingest::approve_spec(
        &pipeline,
        &ctx.config,
        &ctx.data_dir,
        id,
        &actor,
        attestmr_ingest::Origin::Cli,
        accept_open_items,
    )
    .await?;
    writeln!(
        out,
        "spec approved by {actor}; frozen as {}",
        run.spec_id.clone().unwrap_or_default()
    )?;
    report_waiting(&run, ctx, out)
}

pub async fn spec_answer(
    ctx: &Context,
    id: &str,
    requirement: &str,
    question: Option<String>,
    actor: Option<String>,
    text: &str,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let actor = local_actor(actor, Path::new(&run.repo));
    let ctx = &ctx.for_run(Path::new(&run.repo), &run.base_ref, out)?;
    let services = ctx.services().await?;
    let pipeline = ctx.pipeline(&services);
    let spec = attestmr_ingest::steps::answer(
        &pipeline,
        &services.ingest,
        id,
        requirement,
        question.as_deref(),
        text,
        &actor,
        attestmr_ingest::Origin::Cli,
    )
    .await?;
    let left = spec.unanswered_questions();
    writeln!(out, "{requirement} updated; {left} open question(s) remain")?;
    Ok(())
}

pub async fn comment(
    ctx: &Context,
    id: &str,
    author: &str,
    body: &str,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let commands = attestmr_spec::parse_comment(body);
    if commands.is_empty() {
        writeln!(out, "no /attestmr commands found")?;
        return Ok(());
    }
    let run = ctx.store.load_run(id).await?;
    let ctx = &ctx.for_run(Path::new(&run.repo), &run.base_ref, out)?;
    let services = ctx.services().await?;
    let pipeline = ctx.pipeline(&services);
    for parsed in commands {
        match parsed {
            Err(e) => writeln!(out, "ignored: {e}")?,
            Ok(attestmr_spec::Command::Dismiss { finding, reason }) => {
                // Dismissing a finding is an approval decision: only listed people may.
                let allowed: Vec<&String> = ctx
                    .config
                    .policy
                    .spec_approvers
                    .iter()
                    .chain(&ctx.config.policy.required_approvers)
                    .collect();
                if !allowed.iter().any(|a| a.eq_ignore_ascii_case(author)) {
                    writeln!(out, "refused: {author} may not dismiss findings (needs [policy] spec_approvers or required_approvers)")?;
                } else {
                    attestmr_security::step::record_dismissal(
                        &ctx.store, id, &finding, author, &reason,
                    )
                    .await?;
                    writeln!(out, "{finding} dismissed by {author}")?;
                }
            }
            Ok(attestmr_spec::Command::Review) => writeln!(
                out,
                "/attestmr review is handled where the forge event arrives: `attestmr ci-event` in CI, or `attestmr serve`"
            )?,
            Ok(attestmr_spec::Command::Accept { finding }) => {
                attestmr_learn::capture::record_accept(&ctx.store, id, &finding, author).await?;
                writeln!(out, "{finding} accepted by {author}")?;
            }
            Ok(cmd) => match attestmr_ingest::apply_command(
                &pipeline,
                &services.ingest,
                id,
                author,
                attestmr_ingest::Origin::Forge,
                &cmd,
            )
            .await
            {
                Ok(attestmr_ingest::steps::CommandOutcome::Approved { spec_hash }) => {
                    writeln!(out, "approved by {author}; spec frozen as {spec_hash}")?
                }
                Ok(attestmr_ingest::steps::CommandOutcome::Answered { requirement }) => {
                    writeln!(out, "{requirement} updated from {author}'s answer")?
                }
                Ok(attestmr_ingest::steps::CommandOutcome::NotHandledHere) => {
                    writeln!(out, "{cmd:?} is not available in this build yet")?
                }
                Err(e) => writeln!(out, "refused: {e}")?,
            },
        }
    }
    Ok(())
}

pub fn seal_keygen(out: &mut impl Write) -> Result<()> {
    let (secret, recipient) = attestmr_spec::hidden::keygen();
    writeln!(out, "# public key: {recipient}")?;
    writeln!(out, "# Store the line below as a secret (CI variable or ATTESTMR_SEAL_KEY). Anyone holding it can read hidden tests.")?;
    writeln!(out, "{secret}")?;
    Ok(())
}

pub fn risk(
    ctx: &Context,
    repo: &Path,
    base: &str,
    head: &str,
    out: &mut impl Write,
) -> Result<()> {
    risk_with_gates(ctx, repo, base, head, Default::default(), out)
}

fn risk_with_gates(
    ctx: &Context,
    repo: &Path,
    base: &str,
    head: &str,
    gates: attestmr_analysis::risk::GateCounts,
    out: &mut impl Write,
) -> Result<()> {
    let changed = attestmr_analysis::diff::changed_lines(repo, base, head)?;
    let files: Vec<String> = attestmr_analysis::diff::changed_files(repo, base, head)?
        .into_iter()
        .filter(|(s, _)| *s != 'D')
        .map(|(_, p)| p)
        .collect();
    let report = attestmr_analysis::risk::score(&attestmr_analysis::risk::RiskInput {
        repo,
        head_dir: repo,
        head,
        changed: &changed,
        changed_files: &files,
        sensitive_globs: &ctx.config.paths.sensitive,
        gates,
        cache_dir: Some(&ctx.data_dir.join("cache").join("symbols")),
    });
    let route = ctx
        .config
        .policy
        .route(report.score)
        .map(|r| r.name.clone())
        .unwrap_or_default();
    writeln!(out, "risk {} / 100 (route: {route})", report.score)?;
    for f in &report.factors {
        writeln!(
            out,
            "  {:<16} {:>3} / {:<3} {}",
            f.name, f.points, f.max, f.detail
        )?;
    }
    if !report.owners.is_empty() {
        writeln!(out, "owners: {}", report.owners.join(", "))?;
    }
    Ok(())
}

/// The report as the editor extension and the server API consume it.
pub fn report_json(ctx: &Context, report: &attestmr_forge::report::Report) -> serde_json::Value {
    ctx.redactor.redact_json(&serde_json::json!({
        "markdown": report.markdown,
        "ready": report.ready(),
        "blocking": report.blocking,
        "findings": report.inline,
    }))
}

pub async fn report(
    ctx: &Context,
    id: &str,
    check: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let report =
        attestmr_forge::step::local_report(&ctx.store, &ctx.data_dir, &run, &ctx.config).await?;
    if json {
        writeln!(out, "{}", report_json(ctx, &report))?;
    } else {
        write!(out, "{}", ctx.redactor.redact_str(&report.markdown))?;
    }
    if check && !report.ready() {
        anyhow::bail!("blocked: {}", report.blocking.join("; "));
    }
    Ok(())
}

/// Reactions on posted comments, read through the configured forge.
pub struct ForgeReactions(pub std::sync::Arc<dyn attestmr_forge::Forge>);

#[async_trait::async_trait]
impl attestmr_learn::capture::Reactions for ForgeReactions {
    async fn thumbs_down(&self, mr: u64, comment_id: u64) -> Result<Vec<String>, String> {
        let mr = attestmr_forge::MrRef {
            number: mr,
            url: String::new(),
            node_id: None,
        };
        self.0
            .thumbs_down(&mr, comment_id)
            .await
            .map_err(|e| e.to_string())
    }

    async fn resolutions(&self, mr: u64) -> Result<Vec<(u64, bool)>, String> {
        let mr = attestmr_forge::MrRef {
            number: mr,
            url: String::new(),
            node_id: None,
        };
        self.0
            .thread_resolution(&mr)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Infers verdicts for one run, or for every run when `run` is None.
pub async fn learn_sync(ctx: &Context, run: Option<&str>, out: &mut impl Write) -> Result<()> {
    let forge = match &ctx.config.forge {
        Some(cfg) => Some(attestmr_forge::from_config(cfg, &ctx.redactor)?),
        None => None,
    };
    let reactions = forge.map(ForgeReactions);
    let reactions = reactions
        .as_ref()
        .map(|r| r as &dyn attestmr_learn::capture::Reactions);
    let ids = match run {
        Some(id) => vec![parse_id(id)?],
        None => ctx
            .store
            .list_runs(u32::MAX)
            .await?
            .into_iter()
            .map(|(id, _, _)| id)
            .collect(),
    };
    for id in ids {
        let verdicts = attestmr_learn::capture::sync(&ctx.store, id, reactions).await?;
        if !verdicts.is_empty() {
            writeln!(out, "{id}: {} decided finding(s)", verdicts.len())?;
        }
    }
    Ok(())
}

fn print_convention(
    c: &attestmr_learn::conventions::Convention,
    out: &mut impl Write,
) -> Result<()> {
    let status = match &c.status {
        attestmr_learn::conventions::Status::Proposed => "proposed".to_owned(),
        attestmr_learn::conventions::Status::Approved { by } => format!("approved by {by}"),
        attestmr_learn::conventions::Status::Rejected { by } => format!("rejected by {by}"),
    };
    writeln!(
        out,
        "{}  [{}] {}  ({} dismissal(s); {status})",
        c.id, c.category, c.text, c.support
    )?;
    Ok(())
}

pub fn conventions_list(ctx: &Context, repo: &Path, out: &mut impl Write) -> Result<()> {
    let store = attestmr_learn::conventions::ConventionStore::new(&ctx.data_dir, repo);
    let all = store.load()?;
    if all.is_empty() {
        writeln!(
            out,
            "no conventions yet; run `attestmr conventions review` after some dismissals"
        )?;
    }
    for c in &all {
        print_convention(c, out)?;
    }
    Ok(())
}

pub async fn conventions_review(
    ctx: &Context,
    repo: &Path,
    approve: &[String],
    reject: &[String],
    actor: Option<String>,
    out: &mut impl Write,
) -> Result<()> {
    let repo = repo
        .canonicalize()
        .with_context(|| format!("repository {}", repo.display()))?;
    let actor = local_actor(actor, &repo);
    let verdicts: Vec<_> =
        attestmr_learn::capture::repo_verdicts(&ctx.store, &repo.display().to_string())
            .await?
            .into_iter()
            .map(|(_, v)| v)
            .collect();
    let store = attestmr_learn::conventions::ConventionStore::new(&ctx.data_dir, &repo);
    let all = store.refresh(attestmr_learn::conventions::propose(
        &verdicts,
        ctx.config.policy.learn.convention_min_dismissals,
    ))?;
    if !approve.is_empty() || !reject.is_empty() {
        for (ids, yes) in [(approve, true), (reject, false)] {
            for id in ids {
                print_convention(&store.decide(id, yes, &actor)?, out)?;
            }
        }
        return Ok(());
    }
    let proposed: Vec<_> = all
        .iter()
        .filter(|c| c.status == attestmr_learn::conventions::Status::Proposed)
        .collect();
    if proposed.is_empty() {
        writeln!(out, "no proposals waiting for review")?;
        return Ok(());
    }
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        for c in &proposed {
            print_convention(c, out)?;
        }
        writeln!(
            out,
            "approve with --approve <id> or reject with --reject <id>"
        )?;
        return Ok(());
    }
    for c in proposed {
        print_convention(c, out)?;
        write!(out, "approve? [y/n/s=skip] ")?;
        out.flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        match line.trim() {
            "y" | "Y" => print_convention(&store.decide(&c.id, true, &actor)?, out)?,
            "n" | "N" => print_convention(&store.decide(&c.id, false, &actor)?, out)?,
            _ => writeln!(out, "skipped")?,
        }
    }
    Ok(())
}

pub async fn stats(
    ctx: &Context,
    repo: &Path,
    html: Option<&Path>,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    let repo = repo
        .canonicalize()
        .with_context(|| format!("repository {}", repo.display()))?;
    let s = attestmr_learn::stats::collect(
        &ctx.store,
        &repo.display().to_string(),
        ctx.config.policy.learn.min_verdicts,
    )
    .await?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&s)?)?;
    } else {
        write!(out, "{}", attestmr_learn::stats::render_text(&s))?;
    }
    if let Some(path) = html {
        std::fs::write(path, attestmr_learn::stats::render_html(&s))
            .with_context(|| format!("writing {}", path.display()))?;
        writeln!(out, "wrote {}", path.display())?;
    }
    Ok(())
}

/// Runs one finding's proof on the work branch and on its base, in the sandbox.
pub async fn proof_run(ctx: &Context, id: &str, finding: &str, out: &mut impl Write) -> Result<()> {
    use attestmr_review::verify::{ProofRunner, Revision, SandboxRunner};
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let review = run
        .step(attestmr_core::StepKind::Review)
        .and_then(|s| s.output.clone())
        .context("the run has no review yet")?;
    let tiers: Vec<attestmr_review::debate::TieredFinding> =
        serde_json::from_value(review["findings"].clone())?;
    let f = tiers
        .iter()
        .find(|t| t.id == finding)
        .with_context(|| format!("no finding {finding} in run {id}"))?;
    let proof = f
        .proof
        .clone()
        .or_else(|| f.members.first().map(|m| m.finding.proof.clone()))
        .filter(|p| !matches!(p, attestmr_review::Proof::None))
        .with_context(|| format!("{finding} has no executable proof"))?;
    let branch = run
        .step(attestmr_core::StepKind::Code)
        .and_then(|s| {
            s.output
                .as_ref()
                .and_then(|o| o["branch"].as_str().map(String::from))
        })
        .context("the run has no work branch")?;
    let repo = Path::new(&run.repo);
    let tmp = tempfile::tempdir()?;
    let (base, head, _) =
        attestmr_security::scanners::checkouts(repo, &run.base_ref, &branch, tmp.path()).await?;
    let language = attestmr_spec::hidden::conventions::detect(&head, &ctx.config.project.languages)
        .map(|c| c.language)
        .unwrap_or(attestmr_spec::hidden::TestLanguage::Python);
    let sandbox = ctx.sandbox().await;
    let native = attestmr_review::native_proof::NativeSet::for_project(
        &ctx.config.project,
        &ctx.config.sandbox,
    )?;
    let runner = SandboxRunner {
        sandbox: sandbox.as_ref(),
        config: &ctx.config.sandbox,
        language,
        head,
        base,
        native: native.as_ref(),
    };
    let on_head = runner.run(&proof, Revision::Head).await;
    let on_base = runner.run(&proof, Revision::Base).await;
    let result = serde_json::json!({ "finding": finding, "head": on_head, "base": on_base });
    writeln!(out, "{}", ctx.redactor.redact_json(&result))?;
    Ok(())
}

pub async fn acceptance_publish(ctx: &Context, id: &str, out: &mut impl Write) -> Result<()> {
    let id = parse_id(id)?;
    if !ctx.config.policy.hidden_tests.publish_after_approval {
        bail!(
            "set [policy.hidden_tests] publish_after_approval = true to publish acceptance tests"
        );
    }
    let services = ctx.services().await?;
    let open_mr = services
        .open_mr
        .context("publishing needs [forge] configured")?;
    match attestmr_forge::step::publish_acceptance_suite(&open_mr, &ctx.store, id).await? {
        Some(mr) => writeln!(out, "acceptance tests proposed: {}", mr.url)?,
        None => writeln!(out, "run {id} has no sealed hidden tests to publish")?,
    }
    Ok(())
}

/// The commit a work branch points at now: the remote-tracking ref after a
/// best-effort fetch (people may have pushed fixes), else the local branch.
fn current_head(repo: &Path, branch: &str) -> Option<String> {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["-c", "core.hooksPath=/dev/null"])
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
    };
    let _ = git(&["fetch", "--quiet", "origin", branch]);
    git(&[
        "rev-parse",
        "--verify",
        "-q",
        &format!("refs/remotes/origin/{branch}^{{commit}}"),
    ])
    .or_else(|| {
        git(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}^{{commit}}"),
        ])
    })
}

/// Re-runs PROVEN proofs on the current branch head. Exits non-zero while
/// any proven defect is still there, so it can gate CI.
pub async fn verify(ctx: &Context, id: Option<&str>, out: &mut impl Write) -> Result<()> {
    use attestmr_review::replay::{replay, REPLAY_EVENT};
    use attestmr_review::verify::SandboxRunner;
    let ids = match id {
        Some(i) => vec![parse_id(i)?],
        None => ctx
            .store
            .list_runs(u32::MAX)
            .await?
            .into_iter()
            .map(|(id, _, _)| id)
            .collect(),
    };
    let services = ctx.services().await?;
    let sandbox = services.code.sandbox.clone();
    let mut still = 0;
    let mut checked = 0;
    for id in ids {
        let run = ctx.store.load_run(id).await?;
        let Some(review) = run
            .step(attestmr_core::StepKind::Review)
            .and_then(|s| s.output.clone())
        else {
            continue;
        };
        let tiers: Vec<attestmr_review::debate::TieredFinding> =
            serde_json::from_value(review["findings"].clone()).unwrap_or_default();
        if !tiers
            .iter()
            .any(|t| t.tier == attestmr_review::debate::Tier::Proven)
        {
            continue;
        }
        // A closed merge request is done; replaying its proofs changes nothing.
        if !ctx
            .store
            .events_of_kind(id, attestmr_learn::capture::CLOSED_EVENT)
            .await?
            .is_empty()
        {
            continue;
        }
        let Some(branch) = run.step(attestmr_core::StepKind::Code).and_then(|s| {
            s.output
                .as_ref()
                .and_then(|o| o["branch"].as_str().map(String::from))
        }) else {
            continue;
        };
        let repo = Path::new(&run.repo);
        let Some(sha) = current_head(repo, &branch) else {
            writeln!(out, "{id}: branch {branch} not found; skipped")?;
            continue;
        };
        // Checkouts clone by branch name; point a temporary one at the head.
        let temp = format!("attestmr-verify-{id}");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(args)
                .status()
        };
        git(&["branch", "-f", "-q", &temp, &sha])?;
        let tmp = tempfile::tempdir()?;
        let checked_out =
            attestmr_security::scanners::checkouts(repo, &run.base_ref, &temp, tmp.path()).await;
        let _ = git(&["branch", "-D", "-q", &temp]);
        let (base, head, _) = checked_out?;
        let language =
            attestmr_spec::hidden::conventions::detect(&head, &ctx.config.project.languages)
                .map(|c| c.language)
                .unwrap_or(attestmr_spec::hidden::TestLanguage::Python);
        let native = attestmr_review::native_proof::NativeSet::for_project(
            &ctx.config.project,
            &ctx.config.sandbox,
        )?;
        let runner = SandboxRunner {
            sandbox: sandbox.as_ref(),
            config: &ctx.config.sandbox,
            language,
            head,
            base,
            native: native.as_ref(),
        };
        for r in replay(&runner, &tiers, &sha).await {
            checked += 1;
            if r.still_failing {
                still += 1;
            }
            writeln!(
                out,
                "{id} {}: {}",
                r.finding,
                if r.still_failing {
                    "still failing (defect present)"
                } else {
                    "passes now (fixed)"
                }
            )?;
            ctx.store
                .append_event(
                    id,
                    Some(attestmr_core::StepKind::Review),
                    REPLAY_EVENT,
                    &serde_json::to_value(&r)?,
                )
                .await?;
        }
        if let Some(open_mr) = &services.open_mr {
            attestmr_forge::step::refresh_mr(open_mr.clone(), &ctx.store, id).await?;
        }
    }
    writeln!(out, "{checked} proof(s) replayed, {still} still failing")?;
    if still > 0 {
        bail!("{still} proven defect(s) are still present");
    }
    Ok(())
}

/// Edited documents for an existing run: a linked follow-up run with the new
/// spec, a SPEC_DIFF.md for the approver, and the parent's hidden tests
/// reused for unchanged requirements once the new spec is approved.
pub async fn spec_update(
    ctx: &Context,
    parent: &str,
    files: &[std::path::PathBuf],
    lang: &str,
    out: &mut impl Write,
) -> Result<()> {
    let parent = parse_id(parent)?;
    let old_run = ctx.store.load_run(parent).await?;
    let old_dir = attestmr_spec::SpecDir::new(&ctx.data_dir, &parent.to_string());
    let old_spec = old_dir
        .read()
        .with_context(|| format!("run {parent} has no spec yet"))?;
    let mut log = Vec::new();
    let child = ingest(
        ctx,
        files,
        Path::new(&old_run.repo),
        Some(old_run.base_ref.clone()),
        lang,
        &mut log,
    )
    .await?;
    let dir = attestmr_spec::SpecDir::new(&ctx.data_dir, &child.to_string());
    dir.set_parent(&parent.to_string())?;
    let new_spec = dir.read()?;
    let d = attestmr_spec::diff::diff(&old_spec, &new_spec);
    // Which code and tests the changed requirements touch: the follow-up plan.
    let affected = attestmr_spec::diff::affected(&d, &old_spec, Path::new(&old_run.repo));
    std::fs::write(
        dir.diff_path(),
        format!(
            "{}{}",
            attestmr_spec::diff::render(&d, &old_spec, &new_spec, &parent.to_string()),
            attestmr_spec::diff::render_affected(&affected)
        ),
    )?;
    for a in &affected {
        writeln!(
            out,
            "{} touches {} code location(s) and {} test file(s)",
            a.requirement,
            a.code.len(),
            a.tests.len()
        )?;
    }
    ctx.store
        .append_event(
            child,
            None,
            "spec.follows",
            &serde_json::json!({ "parent": parent.to_string(), "diff": d }),
        )
        .await?;
    // A parent still waiting for approval is replaced by this run.
    if old_run.status == attestmr_core::RunStatus::WaitingForHuman {
        ctx.store
            .transition_run(
                parent,
                attestmr_core::RunStatus::WaitingForHuman,
                attestmr_core::RunStatus::Cancelled,
                Some(&format!("superseded by run {child}")),
            )
            .await?;
    }
    writeln!(out, "run {child} follows {parent}")?;
    writeln!(
        out,
        "added: {}",
        if d.added.is_empty() {
            "none".into()
        } else {
            d.added.join(", ")
        }
    )?;
    writeln!(
        out,
        "changed: {}",
        if d.changed.is_empty() {
            "none".into()
        } else {
            d.changed
                .iter()
                .map(|(id, w)| format!("{id} ({})", w.join(", ")))
                .collect::<Vec<_>>()
                .join("; ")
        }
    )?;
    writeln!(
        out,
        "removed: {}",
        if d.removed.is_empty() {
            "none".into()
        } else {
            d.removed.join(", ")
        }
    )?;
    writeln!(
        out,
        "unchanged (tests reused after approval): {}",
        if d.unchanged.is_empty() {
            "none".into()
        } else {
            d.unchanged.join(", ")
        }
    )?;
    writeln!(
        out,
        "review {} and approve with `attestmr spec approve {child}`",
        dir.diff_path().display()
    )?;
    Ok(())
}

/// Tokens (input, output) per requirement each role spends in a step, used
/// until there are enough past runs to go by. Rough by design: the estimate
/// shows them doubled as its upper bound.
fn assumed_tokens(step: attestmr_core::StepKind) -> &'static [(attestmr_core::Role, u64, u64)] {
    use attestmr_core::{Role::*, StepKind::*};
    match step {
        HiddenTests => &[(TestAuthor, 6_000, 3_000), (Judge, 4_000, 600)],
        Security => &[(Triage, 1_500, 300)],
        Review => &[
            (ReviewerA, 12_000, 2_000),
            (ReviewerB, 12_000, 2_000),
            (Judge, 3_000, 500),
        ],
        OpenMr => &[(Summary, 2_000, 400)],
        _ => &[],
    }
}

pub async fn cost_estimate(
    ctx: &Context,
    id: attestmr_core::RunId,
) -> Result<attestmr_core::estimate::Estimate> {
    use attestmr_core::estimate::{estimate, Sample};
    let run = ctx.store.load_run(id).await?;
    let requirements = attestmr_spec::SpecDir::new(&ctx.data_dir, &id.to_string())
        .read()
        .map(|s| s.requirements.len())
        .unwrap_or(0);
    let remaining: Vec<attestmr_core::StepKind> = run
        .steps
        .iter()
        .filter(|s| !s.status.is_done())
        .map(|s| s.kind)
        .collect();
    let mut history = Vec::new();
    for (past, status, _) in ctx.store.list_runs(200).await? {
        if past == id || status != attestmr_core::RunStatus::Completed {
            continue;
        }
        let Ok(spec) = attestmr_spec::SpecDir::new(&ctx.data_dir, &past.to_string()).read() else {
            continue;
        };
        history.push(Sample {
            requirements: spec.requirements.len(),
            by_step: ctx.store.cost(past).await?.by_step,
        });
    }
    let config = &ctx.config;
    Ok(estimate(&remaining, requirements, &history, |step, n| {
        let mut total = attestmr_core::Usd::ZERO;
        for &(role, input, output) in assumed_tokens(step) {
            let Some((_, provider)) = config.provider_for(role) else {
                continue;
            };
            let price = config.pricing.get(&provider.model)?;
            let usage = attestmr_llm::Usage {
                input_tokens: input * n as u64,
                output_tokens: output * n as u64,
                ..Default::default()
            };
            total += attestmr_llm::cost::cost_of(price, &usage);
        }
        Some(total)
    }))
}

fn print_estimate(e: &attestmr_core::estimate::Estimate, out: &mut impl Write) -> Result<()> {
    use attestmr_core::estimate::Basis;
    writeln!(
        out,
        "estimated model cost for {} requirement(s): {} (up to {})",
        e.requirements, e.expected, e.high
    )?;
    for s in &e.steps {
        let basis = match s.basis {
            Basis::History { runs } => format!("from {runs} past runs"),
            Basis::Assumed => "assumed token counts".into(),
            Basis::Unknown => "no price for its model".into(),
        };
        writeln!(
            out,
            "  {:<12} {} (up to {}), {basis}",
            s.step.as_str(),
            s.expected,
            s.high
        )?;
    }
    if e.incomplete {
        writeln!(
            out,
            "  some models have no [pricing] entry; their cost is not included"
        )?;
    }
    writeln!(out, "  coding agents bill on their own account; cap them with workers.agents.<name>.max_budget_usd")?;
    Ok(())
}

pub async fn estimate_cmd(ctx: &Context, id: &str, json: bool, out: &mut impl Write) -> Result<()> {
    let e = cost_estimate(ctx, parse_id(id)?).await?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&e)?)?;
        return Ok(());
    }
    print_estimate(&e, out)
}

/// Before spending: when the upper estimate would pass the run budget, ask
/// on a terminal and refuse elsewhere, unless `yes`.
pub async fn check_budget(
    ctx: &Context,
    id: attestmr_core::RunId,
    yes: bool,
    out: &mut impl Write,
) -> Result<()> {
    let Some(limit) = ctx.config.policy.budgets.max_usd_per_run else {
        return Ok(());
    };
    let e = cost_estimate(ctx, id).await?;
    let spent = ctx.store.cost(id).await?.total;
    if spent + e.high <= limit || yes {
        return Ok(());
    }
    print_estimate(&e, out)?;
    writeln!(out, "spent so far {spent}; policy.budgets.max_usd_per_run is {limit}. The run stops at the limit if the high estimate is right.")?;
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        bail!("the estimate may pass the budget; rerun with --yes to start anyway");
    }
    write!(out, "continue? [y/N] ")?;
    out.flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        bail!("not started");
    }
    Ok(())
}

/// The model-free checks on any branch: the cheating detector and the risk
/// score. Fails when a cheating finding reaches `policy.cheating.block_at`.
pub fn check(
    ctx: &Context,
    repo: &Path,
    base: &str,
    head: &str,
    out: &mut impl Write,
) -> Result<()> {
    use attestmr_analysis::cheating::{detect, DetectOptions, Severity};
    // Phase timings, with ATTESTMR_LOG=debug, for large repositories.
    let clock = std::time::Instant::now();
    let lap = |what: &str| tracing::debug!(phase = what, ms = clock.elapsed().as_millis() as u64);
    let files = attestmr_analysis::diff::file_versions(repo, base, head)?;
    lap("diff");
    let opts = DetectOptions {
        config_changes_required: false,
        severity: Default::default(),
        head_files: attestmr_analysis::scope::cheat_sources(repo, head, &files, 64 << 20),
    };
    lap("cheat sources");
    let mut findings = detect(&files, &opts);
    lap("cheating");
    findings.sort_by_key(|f| std::cmp::Reverse(f.severity));
    let block_at = match ctx.config.policy.cheating.block_at {
        attestmr_core::config::FindingSeverity::Low => Severity::Low,
        attestmr_core::config::FindingSeverity::Medium => Severity::Medium,
        attestmr_core::config::FindingSeverity::High => Severity::High,
    };
    writeln!(
        out,
        "{} changed file(s), {} test-cheating finding(s)",
        files.len(),
        findings.len()
    )?;
    for f in &findings {
        let kind = serde_json::to_value(f.kind)?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let sev = serde_json::to_value(f.severity)?
            .as_str()
            .unwrap_or_default()
            .to_uppercase();
        writeln!(
            out,
            "  {sev:<6} {kind:<26} {}:{}-{}",
            f.file, f.lines.0, f.lines.1
        )?;
        writeln!(out, "         {}", f.evidence.lines().next().unwrap_or(""))?;
    }
    let pii = attestmr_analysis::privacy::flows(&files);
    if !pii.is_empty() {
        writeln!(out, "{} personal data flow(s)", pii.len())?;
        for p in &pii {
            writeln!(
                out,
                "  {}:{}  {} data `{}` into a {:?} call",
                p.file, p.line, p.category, p.field, p.sink
            )?;
        }
    }
    let api = attestmr_analysis::api_diff::relevant(
        attestmr_analysis::api_diff::breaks(&files),
        repo,
        head,
        attestmr_analysis::project::is_application(&ctx.config.project, repo),
    );
    if !api.is_empty() {
        writeln!(out, "{} breaking API change(s)", api.len())?;
        for b in &api {
            writeln!(out, "  {}: {}", b.file, b.what)?;
        }
    }
    let migrations = attestmr_analysis::migrations::check(&files);
    if !migrations.is_empty() {
        writeln!(out, "{} migration finding(s)", migrations.len())?;
        for m in &migrations {
            let kind = serde_json::to_value(m.kind)?
                .as_str()
                .unwrap_or_default()
                .to_owned();
            writeln!(out, "  {kind:<26} {}:{}  {}", m.file, m.line, m.evidence)?;
        }
    }
    let changed = attestmr_analysis::diff::changed_lines(repo, base, head)?;
    let sources = attestmr_analysis::scope::blindspot_sources(repo, head, &files, 128 << 20);
    lap("lead sources");
    let spots = attestmr_analysis::blindspots::analyse(&files, &changed, &sources);
    lap("leads");
    if !spots.is_empty() {
        writeln!(
            out,
            "{} lead(s) reviews often miss (not blocking; worth a look)",
            spots.query_loops.len()
                + spots.unbounded_queries.len()
                + spots.security.len()
                + spots.safety.len()
                + spots.broken_callers.len()
                + spots.duplicates.len()
        )?;
        for l in &spots.query_loops {
            let what = match l.kind {
                attestmr_analysis::blindspots::CallKind::Database => "query in a loop (N+1)",
                attestmr_analysis::blindspots::CallKind::Remote => "remote call in a loop",
                attestmr_analysis::blindspots::CallKind::LazyLoad => "lazy load in a loop (N+1)",
                attestmr_analysis::blindspots::CallKind::EagerPerRow => "eager load per row (N+1)",
            };
            writeln!(out, "  {what:<26} {}:{}  {}", l.file, l.line, l.evidence)?;
        }
        for l in &spots.security {
            let what = match l.kind {
                attestmr_analysis::security_leads::SecurityLeadKind::SqlFromValue => {
                    "SQL built from a value"
                }
                attestmr_analysis::security_leads::SecurityLeadKind::PathFromParameter => {
                    "unchecked path from caller"
                }
            };
            writeln!(out, "  {what:<26} {}:{}  {}", l.file, l.line, l.evidence)?;
        }
        for l in &spots.safety {
            writeln!(
                out,
                "  {:<26} {}:{}  {}",
                l.kind.describe(),
                l.file,
                l.line,
                l.evidence
            )?;
        }
        for u in &spots.unbounded_queries {
            writeln!(
                out,
                "  {:<26} {}:{}  {}",
                "loads every row", u.file, u.line, u.evidence
            )?;
        }
        for b in &spots.broken_callers {
            match &b.signature {
                Some(sig) => writeln!(
                    out,
                    "  {:<26} {} in {} {sig}; called with fewer at {}",
                    "called the old way",
                    b.symbol,
                    b.removed_from,
                    b.called_at.join(", ")
                )?,
                None => writeln!(
                    out,
                    "  {:<26} {} removed from {}, still called at {}",
                    "removed but still called",
                    b.symbol,
                    b.removed_from,
                    b.called_at.join(", ")
                )?,
            }
        }
        for d in &spots.duplicates {
            writeln!(
                out,
                "  {:<26} {} at {} (existing: {})",
                "duplicates a helper", d.name, d.added_at, d.existing
            )?;
        }
    }
    let map = attestmr_analysis::codemap::build(repo, base, head, &changed);
    lap("impact map");
    let impact = attestmr_analysis::codemap::summary_lines(&map);
    if !impact.is_empty() {
        writeln!(
            out,
            "\nwho depends on the changed code ({} not reached by any test)",
            map.untested().len()
        )?;
        for l in &impact {
            writeln!(out, "  {l}")?;
        }
    }
    if !spots.rule_changes.is_empty() {
        writeln!(
            out,
            "\n{} business rule(s) changed in existing code (confirm each is intended; the review checks whether a test notices)",
            spots.rule_changes.len()
        )?;
        for c in &spots.rule_changes {
            writeln!(
                out,
                "  {:<26} {}:{} {}  {}",
                c.kind.describe(),
                c.file,
                c.line,
                c.function,
                attestmr_analysis::rules::summary(c)
            )?;
        }
    }
    writeln!(out)?;
    let gates = attestmr_analysis::risk::GateCounts {
        cheating_findings: findings.len(),
        security_findings: 0,
    };
    risk_with_gates(ctx, repo, base, head, gates, out)?;
    lap("risk");
    let blocking = findings.iter().filter(|f| f.severity >= block_at).count();
    if blocking > 0 {
        bail!("{blocking} blocking test-cheating finding(s)");
    }
    Ok(())
}

/// Rebuilds incident memory; with `[memory.embeddings]`, also embeds every
/// document for semantic search.
pub async fn memory_index(ctx: &Context, repo: &Path, out: &mut impl Write) -> Result<()> {
    use attestmr_analysis::memory::{collect_docs, embedding_text, Memory, Vectors};
    let cfg = &ctx.config.memory;
    let docs = collect_docs(
        repo,
        "HEAD",
        &cfg.postmortem_dirs,
        cfg.max_fix_commits,
        None,
    );
    let dir = Memory::dir(&ctx.data_dir, repo);
    Memory::rebuild(&dir, &docs)?;
    writeln!(out, "indexed {} incident document(s)", docs.len())?;
    let redactor = attestmr_core::Redactor::new();
    if let Some(embedder) = attestmr_llm::embed::from_config(&ctx.config, &redactor)? {
        let texts: Vec<String> = docs.iter().map(embedding_text).collect();
        let vectors = embedder.embed(&texts).await?;
        Memory::save_vectors(
            &dir,
            &Vectors {
                model: embedder.model().to_owned(),
                ids: docs.iter().map(|d| d.id.clone()).collect(),
                vectors,
            },
        )?;
        writeln!(
            out,
            "embedded {} document(s) with {}",
            docs.len(),
            embedder.model()
        )?;
    }
    Ok(())
}

/// The model-free checks replayed on the last merged changes, compared with
/// which changes later needed a fix or a revert.
pub fn backtest(
    ctx: &Context,
    repo: &Path,
    branch: &str,
    last: usize,
    window_days: i64,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    use attestmr_analysis::cheating::Severity;
    let block_at = match ctx.config.policy.cheating.block_at {
        attestmr_core::config::FindingSeverity::Low => Severity::Low,
        attestmr_core::config::FindingSeverity::Medium => Severity::Medium,
        attestmr_core::config::FindingSeverity::High => Severity::High,
    };
    let bt = attestmr_analysis::backtest::run(repo, branch, last, window_days, block_at);
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&bt)?)?;
        return Ok(());
    }
    for c in &bt.changes {
        let mark = match (c.flagged, c.needed_fix.is_empty()) {
            (true, false) => "FLAGGED, later fixed",
            (true, true) => "FLAGGED",
            (false, false) => "later fixed, not flagged",
            (false, true) => "",
        };
        writeln!(
            out,
            "{} {:<60} {mark}",
            &c.sha[..10],
            c.subject.chars().take(60).collect::<String>()
        )?;
        for f in c.findings.iter().filter(|f| f.severity >= block_at) {
            writeln!(
                out,
                "    {:?} {}:{}  {}",
                f.kind,
                f.file,
                f.lines.0,
                f.evidence.lines().next().unwrap_or("")
            )?;
        }
        for fix in &c.needed_fix {
            writeln!(
                out,
                "    fixed {} day(s) later by {} {}",
                fix.days_after,
                &fix.sha[..10],
                fix.subject
            )?;
        }
    }
    writeln!(out)?;
    writeln!(
        out,
        "{} change(s) on {}; {} needed a fix or revert within {window_days} days.",
        bt.changes.len(),
        bt.branch,
        bt.needed_fix
    )?;
    writeln!(
        out,
        "The model-free checks flagged {}: {} of them later needed a fix, {} did not (false alarms, or problems still there).",
        bt.flagged, bt.flagged_and_needed_fix, bt.flagged_without_fix
    )?;
    writeln!(
        out,
        "Of the {} that needed a fix, {} were flagged.",
        bt.needed_fix, bt.flagged_and_needed_fix
    )?;
    writeln!(out, "This covers the cheating detector only; reviews with proofs and hidden tests need a spec and models.")?;
    writeln!(out, "Past changes have no spec, so every CI or lint configuration edit counts as unrequested here.")?;
    Ok(())
}

/// Calls the functions changed between two revisions with generated inputs
/// on both and reports any difference. Fails when behaviour changed.
pub async fn equivalence(
    ctx: &Context,
    repo: &Path,
    base: &str,
    head: &str,
    inputs: usize,
    json: bool,
    out: &mut impl Write,
) -> Result<()> {
    use attestmr_quality::equivalence::Verdict;
    let sandbox = ctx.sandbox().await;
    let results = attestmr_quality::equivalence::check(
        repo,
        base,
        head,
        &ctx.config.project,
        sandbox.as_ref(),
        &ctx.config.sandbox,
        inputs,
    )
    .await?;
    if json {
        writeln!(out, "{}", serde_json::to_string_pretty(&results)?)?;
    } else {
        for r in &results {
            let what = match &r.verdict {
                Verdict::Same { inputs } => format!("same results for {inputs} inputs"),
                Verdict::Changed {
                    input,
                    before,
                    after,
                } => format!("CHANGED: input {input} gave {before} before, {after} after"),
                Verdict::Nondeterministic => {
                    "not compared: results differ between calls on the old code".into()
                }
                Verdict::Skipped { reason } => format!("not compared: {reason}"),
            };
            writeln!(out, "{}::{}  {what}", r.file, r.function)?;
        }
        if results.is_empty() {
            writeln!(
                out,
                "no changed Python, JavaScript or TypeScript function exists in both revisions"
            )?;
        }
    }
    let changed = results
        .iter()
        .filter(|r| matches!(r.verdict, Verdict::Changed { .. }))
        .count();
    if changed > 0 {
        bail!("{changed} function(s) changed behaviour");
    }
    Ok(())
}

fn print_links(links: &[attestmr_learn::incidents::Linked], out: &mut impl Write) -> Result<()> {
    if links.is_empty() {
        writeln!(out, "no AttestMR run introduced the failing lines")?;
    }
    for l in links {
        writeln!(
            out,
            "{} {}:{} came from run {} (commit {}): {}",
            l.incident,
            l.file,
            l.line,
            l.run,
            &l.commit[..10.min(l.commit.len())],
            if l.flagged {
                "AttestMR flagged it"
            } else {
                "MISSED"
            }
        )?;
    }
    Ok(())
}

/// Records an incident at file:line and links it to the run that introduced it.
pub async fn incident_add(
    ctx: &Context,
    repo: &Path,
    id: &str,
    title: &str,
    url: Option<String>,
    frames: Vec<(String, u32)>,
    out: &mut impl Write,
) -> Result<()> {
    let incident = attestmr_learn::incidents::Incident {
        source: "manual".into(),
        id: id.into(),
        title: title.into(),
        url,
        frames,
    };
    let links = attestmr_learn::incidents::link(&ctx.store, repo, &incident).await?;
    print_links(&links, out)
}

/// Imports recent unresolved Sentry issues and links each to the run that
/// introduced its failing lines.
/// Where to read Sentry issues from.
pub struct SentrySource {
    pub base_url: String,
    pub org: String,
    pub project: String,
    pub token_env: String,
    pub period: String,
}

pub async fn incidents_sentry(
    ctx: &Context,
    repo: &Path,
    src: &SentrySource,
    out: &mut impl Write,
) -> Result<()> {
    let SentrySource {
        base_url,
        org,
        project,
        token_env,
        period,
    } = src;
    let token = std::env::var(token_env).with_context(|| format!("{token_env} is not set"))?;
    ctx.redactor.register(token.clone());
    let client = attestmr_core::privacy::guard_client(reqwest::Client::builder())
        .user_agent(concat!("attestmr/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let base = base_url.trim_end_matches('/');
    let get = |url: String| {
        let req = client.get(url).bearer_auth(&token);
        async move {
            let resp = req
                .send()
                .await
                .map_err(|e| anyhow::anyhow!("sentry request failed: {}", e.without_url()))?;
            if !resp.status().is_success() {
                bail!("sentry answered HTTP {}", resp.status().as_u16());
            }
            Ok::<serde_json::Value, anyhow::Error>(resp.json().await?)
        }
    };
    let issues = get(format!(
        "{base}/api/0/projects/{org}/{project}/issues/?query=is:unresolved&statsPeriod={period}"
    ))
    .await?;
    let files: Vec<String> = attestmr_analysis::diff::code_files_at(repo, "HEAD", 64 << 20)
        .unwrap_or_default()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    let mut all = Vec::new();
    for issue in issues.as_array().into_iter().flatten().take(100) {
        let Some(id) = issue["id"].as_str() else {
            continue;
        };
        let event = get(format!("{base}/api/0/issues/{id}/events/latest/")).await?;
        let frames = attestmr_learn::incidents::sentry_frames(&event, &files);
        if frames.is_empty() {
            continue;
        }
        let incident = attestmr_learn::incidents::Incident {
            source: "sentry".into(),
            id: issue["shortId"].as_str().unwrap_or(id).to_owned(),
            title: issue["title"].as_str().unwrap_or("").to_owned(),
            url: issue["permalink"].as_str().map(String::from),
            frames,
        };
        all.extend(attestmr_learn::incidents::link(&ctx.store, repo, &incident).await?);
    }
    print_links(&all, out)
}

/// Writes the signed attestation (DSSE envelope with an in-toto Statement) of a run.
pub async fn attest(
    ctx: &Context,
    id: &str,
    key_env: &str,
    out_path: Option<&Path>,
    out: &mut impl Write,
) -> Result<()> {
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let branch = run
        .step(attestmr_core::StepKind::Code)
        .and_then(|s| s.output.as_ref())
        .and_then(|o| o["branch"].as_str().map(String::from))
        .context("the run has no work branch to attest")?;
    let commit = std::process::Command::new("git")
        .arg("-C")
        .arg(&run.repo)
        .args(["rev-parse", &branch])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .with_context(|| format!("cannot resolve {branch}"))?;
    let seed = std::env::var(key_env).with_context(|| {
        format!("{key_env} is not set; create a key with `attestmr attest keygen`")
    })?;
    ctx.redactor.register(seed.clone());
    let predicate =
        attestmr_forge::attest::predicate(&ctx.store, &ctx.data_dir, &run, &ctx.config).await?;
    let statement = attestmr_forge::attest::statement(
        &format!("git+{}@{branch}", run.repo),
        &commit,
        predicate,
    );
    let envelope = attestmr_forge::attest::sign(&statement, &seed)?;
    let text = serde_json::to_string(&envelope)?;
    match out_path {
        Some(p) => {
            std::fs::write(p, format!("{text}\n"))?;
            writeln!(
                out,
                "wrote {} for commit {}",
                p.display(),
                &commit[..12.min(commit.len())]
            )?;
        }
        None => writeln!(out, "{text}")?,
    }
    Ok(())
}

pub fn attest_verify(path: &Path, public: &str, out: &mut impl Write) -> Result<()> {
    let text = std::fs::read_to_string(path)?;
    let envelope: serde_json::Value = serde_json::from_str(text.trim())?;
    let statement = attestmr_forge::attest::verify(&envelope, public)?;
    writeln!(out, "valid signature")?;
    writeln!(out, "{}", serde_json::to_string_pretty(&statement)?)?;
    Ok(())
}

/// Writes the audit evidence for a run: evidence.json, evidence.md and,
/// when a signing key is set, the signed attestation.
pub async fn evidence(
    ctx: &Context,
    id: &str,
    dir: &Path,
    key_env: &str,
    out: &mut impl Write,
) -> Result<()> {
    let run = ctx.store.load_run(parse_id(id)?).await?;
    let (json, md) =
        attestmr_forge::attest::evidence(&ctx.store, &ctx.data_dir, &run, &ctx.config).await?;
    std::fs::create_dir_all(dir)?;
    std::fs::write(
        dir.join("evidence.json"),
        serde_json::to_string_pretty(&json)?,
    )?;
    std::fs::write(dir.join("evidence.md"), ctx.redactor.redact_str(&md))?;
    writeln!(
        out,
        "wrote {} and {}",
        dir.join("evidence.json").display(),
        dir.join("evidence.md").display()
    )?;
    if std::env::var(key_env).is_ok() {
        let mut sink = Vec::new();
        attest(
            ctx,
            id,
            key_env,
            Some(&dir.join("attestation.intoto.json")),
            &mut sink,
        )
        .await?;
        writeln!(
            out,
            "wrote {}",
            dir.join("attestation.intoto.json").display()
        )?;
    }
    Ok(())
}

/// Proves or disproves the claims other reviewers made on a run's merge
/// request, and posts one summary comment.
pub async fn prove_comments(
    ctx: &Context,
    id: &str,
    authors: &[String],
    out: &mut impl Write,
) -> Result<()> {
    use attestmr_review::claims::{prove_claim, summary};
    let id = parse_id(id)?;
    let run = ctx.store.load_run(id).await?;
    let services = ctx.services().await?;
    let open_mr = services.open_mr.as_ref().context("no [forge] configured")?;
    let mr: attestmr_forge::MrRef = ctx
        .store
        .events_of_kind(id, attestmr_forge::step::MR_EVENT)
        .await?
        .last()
        .and_then(|e| serde_json::from_value(e.payload["mr"].clone()).ok())
        .context("the run has no merge request")?;
    let branch = run
        .step(attestmr_core::StepKind::Code)
        .and_then(|s| s.output.as_ref())
        .and_then(|o| o["branch"].as_str().map(String::from))
        .context("the run has no work branch")?;
    let bot = ctx
        .config
        .forge
        .as_ref()
        .and_then(|f| f.bot_username.clone())
        .unwrap_or_default();
    let comments: Vec<attestmr_forge::ForgeComment> = open_mr
        .forge
        .comments(&mr)
        .await?
        .into_iter()
        .filter(|c| {
            c.author != bot
                && !c.body.trim_start().starts_with("/attestmr")
                && !c.body.contains("AttestMR checked")
        })
        .filter(|c| {
            authors.is_empty()
                || authors
                    .iter()
                    .any(|a| a.trim_start_matches('@').eq_ignore_ascii_case(&c.author))
        })
        .collect();
    if comments.is_empty() {
        writeln!(out, "no comments from other reviewers")?;
        return Ok(());
    }
    let repo = Path::new(&run.repo);
    let tmp = tempfile::tempdir()?;
    let (base, head, _) =
        attestmr_security::scanners::checkouts(repo, &run.base_ref, &branch, tmp.path()).await?;
    let language = attestmr_spec::hidden::conventions::detect(&head, &ctx.config.project.languages)
        .map(|c| c.language)
        .unwrap_or(attestmr_spec::hidden::TestLanguage::Python);
    let native = attestmr_review::native_proof::NativeSet::for_project(
        &ctx.config.project,
        &ctx.config.sandbox,
    )?;
    let runner = attestmr_review::verify::SandboxRunner {
        sandbox: services.code.sandbox.as_ref(),
        config: &ctx.config.sandbox,
        language,
        head,
        base,
        native: native.as_ref(),
    };
    let model = services
        .hidden
        .providers
        .for_role(attestmr_core::Role::ReviewerA)?;
    let diff = attestmr_analysis::diff::raw_diff(repo, &run.base_ref, &branch)?;
    let lang = format!("{language:?}").to_lowercase();
    let mut results = Vec::new();
    for c in &comments {
        let r = prove_claim(
            model.as_ref(),
            &runner,
            &lang,
            &diff,
            c.id,
            &c.author,
            &c.body,
        )
        .await?;
        writeln!(
            out,
            "{:?}: {} ({})",
            r.verdict,
            c.body.lines().next().unwrap_or(""),
            r.author
        )?;
        results.push(r);
    }
    let body = ctx.redactor.redact_str(&summary(&results));
    open_mr.forge.comment(&mr, &body).await?;
    ctx.store
        .append_event(id, None, "claims.checked", &serde_json::to_value(&results)?)
        .await?;
    Ok(())
}

/// Times changed Python functions on both revisions and reports clear slowdowns.
pub async fn perf(
    ctx: &Context,
    repo: &Path,
    base: &str,
    head: &str,
    out: &mut impl Write,
) -> Result<()> {
    let sandbox = ctx.sandbox().await;
    let results = attestmr_quality::perf::measure_project(
        repo,
        base,
        head,
        &ctx.config.project,
        sandbox.as_ref(),
        &ctx.config.sandbox,
        &ctx.config.policy.performance.paths,
    )
    .await?;
    for r in &results {
        writeln!(
            out,
            "{}::{}  {:+.0}%  ({:.3} ms to {:.3} ms, p = {:.4}){}",
            r.file,
            r.function,
            r.change * 100.0,
            r.base_ms,
            r.head_ms,
            r.p_value,
            if r.regression { "  SLOWER" } else { "" }
        )?;
    }
    if results.is_empty() {
        writeln!(
            out,
            "no changed Python function with generatable inputs exists in both revisions"
        )?;
    }
    Ok(())
}

/// Installs, builds and tests each component in the sandbox, as a run would,
/// and says what works. The committed state of the current branch is used.
pub async fn doctor(
    ctx: &Context,
    repo: &Path,
    only: Option<&str>,
    out: &mut impl Write,
) -> Result<()> {
    let repo = repo
        .canonicalize()
        .with_context(|| format!("repository {}", repo.display()))?;
    let branch = current_branch(&repo)
        .context("check out a branch first; uncommitted changes are not included")?;
    let project = &ctx.config.project;
    let compose = project
        .compose_file
        .as_deref()
        .and_then(|f| std::fs::read_to_string(repo.join(f)).ok());
    let services = attestmr_sandbox::services::resolve(project, compose.as_deref())
        .map_err(anyhow::Error::msg)?;
    for s in &services {
        writeln!(
            out,
            "service    {} ({}){}",
            s.alias,
            s.image,
            if s.ready.is_some() {
                ", waits until ready"
            } else {
                ", no readiness check"
            }
        )?;
    }
    let parts: Vec<(String, attestmr_core::config::ProjectConfig)> =
        if project.components.is_empty() {
            vec![(String::from("(repository)"), project.clone())]
        } else {
            project
                .components
                .iter()
                .filter(|c| only.is_none_or(|o| o == c.name))
                .map(|c| (c.name.clone(), project.component_view(c)))
                .collect()
        };
    if parts.is_empty() {
        bail!("no component named {:?}", only.unwrap_or_default());
    }
    let sandbox = ctx.sandbox().await;
    let mut failures = 0usize;
    for (name, view) in parts {
        writeln!(
            out,
            "\n{name}: {}",
            view.languages
                .iter()
                .map(|l| format!("{l:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )?;
        if view.test_commands.is_empty() && view.build_commands.is_empty() {
            writeln!(out, "  no build or test commands configured")?;
            continue;
        }
        let started = std::time::Instant::now();
        let run = attestmr_quality::visible::run_visible(
            &repo,
            &branch,
            &view,
            sandbox.as_ref(),
            &ctx.config.sandbox,
            &ctx.redactor,
            &services,
        )
        .await?;
        for c in &run.commands {
            let mark = if c.flaky {
                "flaky"
            } else if c.passed {
                "ok"
            } else {
                failures += 1;
                "FAILED"
            };
            writeln!(
                out,
                "  {:<8} {:<6} {}",
                format!("{:?}", c.kind).to_lowercase(),
                mark,
                c.command
            )?;
            for t in &c.failed_tests {
                writeln!(out, "           failing test: {t}")?;
            }
            for t in &c.flaky_tests {
                writeln!(out, "           flaky test: {t}")?;
            }
            if !c.passed {
                for line in c
                    .tail
                    .lines()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    writeln!(out, "           {line}")?;
                }
            }
        }
        match (&run.coverage, &run.coverage_error) {
            (Some(m), _) => writeln!(out, "  coverage {} files", m.len())?,
            (None, Some(e)) => writeln!(out, "  coverage not read: {e}")?,
            _ => {}
        }
        writeln!(out, "  took {}s", started.elapsed().as_secs())?;
    }
    if failures > 0 {
        bail!("{failures} command(s) failed; fix the configuration before the first run")
    }
    writeln!(out, "\nready: every command passed in the sandbox")?;
    Ok(())
}

/// Stands in for the coding agent in review mode: the change already exists.
struct ExistingChange {
    head: String,
    mr: Option<u64>,
}

#[async_trait::async_trait]
impl attestmr_core::pipeline::StepHandler for ExistingChange {
    async fn run(
        &self,
        _ctx: &attestmr_core::pipeline::StepContext,
    ) -> Result<attestmr_core::pipeline::StepOutcome, attestmr_core::pipeline::StepError> {
        Ok(attestmr_core::pipeline::StepOutcome::Completed(
            serde_json::json!({
                "branch": self.head,
                "review_only": true,
                "mr": self.mr,
                "not_delivered": [],
            }),
        ))
    }
}

/// The spec a review checks the change against: the merge request's title
/// and description, which say what the change is meant to do. Nobody
/// approved it, and the report says so.
fn description_spec(title: &str, description: &str) -> attestmr_spec::Spec {
    use attestmr_analysis::cheating::rules_manipulation::neutralize;
    use attestmr_spec::*;
    let (title, _) = neutralize(title.trim());
    let (description, _) = neutralize(description.trim());
    let statement = match (title.is_empty(), description.is_empty()) {
        (true, true) => {
            "The change keeps existing behaviour working and introduces no defects.".to_owned()
        }
        (false, true) => title.clone(),
        (_, false) => description,
    };
    Spec {
        schema_version: spec::SCHEMA_VERSION,
        run_id: String::new(),
        bilingual: false,
        sources: vec![],
        requirements: vec![Requirement {
            id: "REQ-001".into(),
            title_en: if title.is_empty() {
                "The change as described".into()
            } else {
                title
            },
            title_bn: None,
            statement,
            acceptance_criteria: vec![],
            priority: Priority::Must,
            source_refs: vec![],
            source_language: SourceLanguage::En,
            open_questions: vec![],
        }],
        contract: InterfaceContract::default(),
        non_goals: vec![],
        contradictions: vec![],
        flags: vec![],
        quarantined: vec![],
        notes: vec![
            "Review mode: taken from the merge request's title and description, not approved by anyone.".into(),
        ],
    }
}

pub struct ReviewArgs {
    pub repo: std::path::PathBuf,
    pub base: String,
    pub head: String,
    pub title: String,
    pub description: String,
    pub mr: Option<u64>,
    pub check: bool,
}

/// Review mode: the checks and the proof-based review on a change written
/// by someone else (a person, Copilot, any agent). Nothing is coded, pushed
/// or merged; findings go to the report and, with `--mr`, onto that merge
/// request as comments.
pub async fn review(ctx: &Context, args: ReviewArgs, out: &mut impl Write) -> Result<RunId> {
    use attestmr_core::StepKind as K;
    let repo = args
        .repo
        .canonicalize()
        .with_context(|| format!("repository {}", args.repo.display()))?;
    // Pinned to a commit: a push during the review must not change what is reviewed.
    let head = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "rev-parse",
            "--verify",
            &format!("{}^{{commit}}", args.head),
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .with_context(|| format!("{} is not a commit in {}", args.head, repo.display()))?;
    let mut rctx = ctx.for_run(&repo, &args.base, out)?;
    // Nobody here may change the code: no tests added by an agent, no fix loops.
    rctx.config.policy.quality.add_tests_attempts = 0;
    rctx.config.policy.review.max_fix_loops = 0;
    if args.mr.is_some() && rctx.config.forge.is_none() {
        bail!("--mr needs a [forge] section to post to");
    }
    // The steps check out branches by name. A temporary one points at the
    // pinned commit; its name stays the same across pushes to the same
    // merge request, so a later review only looks again at what changed.
    let label: String = match args.mr {
        Some(n) => format!("mr-{n}"),
        None => args
            .head
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect(),
    };
    let branch = format!("attestmr-review/{label}");
    let made = std::process::Command::new("git")
        .current_dir(&repo)
        .args(["branch", "-f", &branch, &head])
        .output()?;
    if !made.status.success() {
        bail!(
            "cannot create {branch}: {}",
            String::from_utf8_lossy(&made.stderr).trim()
        );
    }
    struct Cleanup<'a>(&'a Path, String);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = std::process::Command::new("git")
                .current_dir(self.0)
                .args(["branch", "-D", &self.1])
                .output();
        }
    }
    let _cleanup = Cleanup(&repo, branch.clone());
    // CI checkouts often have the base only as `origin/main`; the steps need
    // a local branch for it too.
    let local_base = std::process::Command::new("git")
        .current_dir(&repo)
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{}", args.base),
        ])
        .status()
        .is_ok_and(|s| s.success());
    let base_branch = if local_base {
        args.base.clone()
    } else {
        let name = format!("{branch}-base");
        let made = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["branch", "-f", &name, &format!("{}^{{commit}}", args.base)])
            .output()?;
        if !made.status.success() {
            bail!(
                "{} is not a branch or commit in {}",
                args.base,
                repo.display()
            );
        }
        name
    };
    let _base_cleanup = (!local_base).then(|| Cleanup(&repo, base_branch.clone()));
    let services = rctx.services().await?;
    let pipeline = rctx.pipeline_with(
        &services,
        Some(std::sync::Arc::new(ExistingChange {
            head: branch.clone(),
            mr: args.mr,
        })),
    );
    let run = rctx
        .store
        .create_run(attestmr_core::NewRun {
            repo: repo.display().to_string(),
            base_ref: base_branch.clone(),
            plan: vec![
                K::Code,
                K::Test,
                K::CheatCheck,
                K::Security,
                K::Risk,
                K::Mutation,
                K::Review,
                K::OpenMr,
                K::Learn,
            ],
        })
        .await?;
    let mut spec = description_spec(&args.title, &args.description);
    spec.run_id = run.id.to_string();
    let dir = attestmr_spec::SpecDir::new(&rctx.data_dir, &run.id.to_string());
    dir.write(&spec)?;
    let hash = spec.hash();
    dir.record_approval(&attestmr_spec::Approval {
        spec_hash: hash.clone(),
        approved_by: "review mode".into(),
        open_items_accepted: true,
    })?;
    rctx.store.freeze_spec(run.id, &hash).await?;
    writeln!(
        out,
        "run {} reviews {} against {}",
        run.id,
        &head[..head.len().min(12)],
        args.base
    )?;
    // The static findings first, in seconds; the full report replaces them.
    if let (Some(n), Some(open_mr)) = (args.mr, &services.open_mr) {
        match progress_report(&repo, &base_branch, &branch) {
            Ok(text) => {
                if let Err(e) = attestmr_forge::step::post_progress(open_mr, n, &text).await {
                    tracing::warn!(error = %e, "could not post the early review comment");
                }
            }
            Err(e) => tracing::warn!(error = %e, "static pass for the early comment failed"),
        }
    }
    let run = pipeline.drive(run.id).await?;
    if run.status == attestmr_core::RunStatus::Failed {
        let err = run
            .steps
            .iter()
            .find_map(|s| s.error.clone())
            .unwrap_or_default();
        bail!("review {} failed: {err}", run.id);
    }
    let report =
        attestmr_forge::step::local_report(&rctx.store, &rctx.data_dir, &run, &rctx.config).await?;
    write!(out, "{}", rctx.redactor.redact_str(&report.markdown))?;
    if args.check && !report.ready() {
        bail!("blocked: {}", report.blocking.join("; "));
    }
    Ok(run.id)
}

/// First line after the shebang of the hook `hook install` writes.
const HOOK_MARKER: &str = "# attestmr pre-push hook";

/// The pre-push hook: for each pushed branch, `attestmr check` from where
/// the remote was (or the merge base with the remote's default branch for
/// a new branch) to what is pushed.
const PRE_PUSH: &str = r#"#!/bin/sh
# attestmr pre-push hook
# Checks what is pushed with `attestmr check`: test-cheating findings stop
# the push; leads and changed business rules are printed. Remove it with
# `attestmr hook uninstall`.
command -v attestmr >/dev/null 2>&1 || { echo "attestmr is not installed; pre-push check skipped" >&2; exit 0; }
[ -f attestmr.toml ] || { echo "no attestmr.toml; pre-push check skipped" >&2; exit 0; }
status=0
while read -r local_ref local_sha remote_ref remote_sha; do
  # An all-zero id is a deleted branch (local) or a new one (remote).
  case "$local_sha" in *[!0]*) ;; *) continue ;; esac
  case "$remote_sha" in
    *[!0]*) base=$remote_sha ;;
    *) base=$(git merge-base "$local_sha" refs/remotes/origin/HEAD 2>/dev/null) || continue ;;
  esac
  git cat-file -e "$base^{commit}" 2>/dev/null || continue
  echo "attestmr: checking $local_ref" >&2
  attestmr check --base "$base" --head "$local_sha" || status=1
done
exit $status
"#;

fn git_out(repo: &Path, args: &[&str]) -> Option<String> {
    std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

/// Where the repository's own hooks live, unless `core.hooksPath` points
/// elsewhere: that folder may be shared by every repository on the machine.
fn own_hooks_dir(repo: &Path) -> Result<std::path::PathBuf> {
    if let Some(shared) =
        git_out(repo, &["config", "--get", "core.hooksPath"]).filter(|p| !p.is_empty())
    {
        bail!(
            "core.hooksPath is set to {shared}; hooks there may run for every repository. Add `attestmr check` to your pre-push hook there instead (see `attestmr hook install` in the docs)"
        );
    }
    let dir = git_out(repo, &["rev-parse", "--git-path", "hooks"])
        .ok_or_else(|| anyhow::anyhow!("{} is not a git repository", repo.display()))?;
    let dir = std::path::PathBuf::from(dir);
    Ok(if dir.is_absolute() {
        dir
    } else {
        repo.join(dir)
    })
}

pub fn hook_install(repo: &Path, force: bool, out: &mut impl Write) -> Result<()> {
    let dir = own_hooks_dir(repo)?;
    let path = dir.join("pre-push");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        if !existing.contains(HOOK_MARKER) && !force {
            bail!(
                "{} already exists and was not written by attestmr; add `attestmr check` to it, or pass --force to replace it",
                path.display()
            );
        }
    }
    std::fs::create_dir_all(&dir)?;
    std::fs::write(&path, PRE_PUSH).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    writeln!(
        out,
        "Wrote {}. Each push is checked with `attestmr check`.",
        path.display()
    )?;
    Ok(())
}

pub fn hook_uninstall(repo: &Path, out: &mut impl Write) -> Result<()> {
    let path = own_hooks_dir(repo)?.join("pre-push");
    match std::fs::read_to_string(&path) {
        Ok(text) if text.contains(HOOK_MARKER) => {
            std::fs::remove_file(&path)?;
            writeln!(out, "Removed {}.", path.display())?;
        }
        Ok(_) => writeln!(
            out,
            "{} was not written by attestmr; left alone.",
            path.display()
        )?,
        Err(_) => writeln!(out, "No pre-push hook to remove.")?,
    }
    Ok(())
}

/// The early review comment: cheating findings, leads, changed rules and
/// the impact map, all from a static pass that runs nothing.
fn progress_report(repo: &Path, base: &str, head: &str) -> Result<String> {
    use attestmr_analysis::cheating::{detect, DetectOptions};
    let files = attestmr_analysis::diff::file_versions(repo, base, head)?;
    let opts = DetectOptions {
        config_changes_required: false,
        severity: Default::default(),
        head_files: attestmr_analysis::scope::cheat_sources(repo, head, &files, 64 << 20),
    };
    let findings = detect(&files, &opts);
    let changed = attestmr_analysis::diff::changed_lines(repo, base, head)?;
    let sources = attestmr_analysis::scope::blindspot_sources(repo, head, &files, 128 << 20);
    let spots = attestmr_analysis::blindspots::analyse(&files, &changed, &sources);
    let map = attestmr_analysis::codemap::build(repo, base, head, &changed);
    Ok(attestmr_forge::report::progress(
        &serde_json::to_value(&findings)?,
        &serde_json::to_value(&spots)?,
        &map,
    ))
}
