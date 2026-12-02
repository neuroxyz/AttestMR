//! A signed record of a run: which agent and models wrote and reviewed the
//! change, which checks ran and what they found, and who approved what. It
//! is an in-toto Statement (v1) about the work branch's head commit, signed
//! in a DSSE envelope with Ed25519, so it can sit next to SLSA provenance
//! and be checked by anyone with the public key.

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const APPROVED_EVENT: &str = "forge.approved";
pub const PAYLOAD_TYPE: &str = "application/vnd.in-toto+json";
pub const PREDICATE_TYPE: &str = "https://github.com/neuroxyz/AttestMR/attestation/review/v1";

#[derive(Debug, thiserror::Error)]
pub enum AttestError {
    #[error("{0}")]
    Key(String),
    #[error("{0}")]
    Envelope(String),
}

/// A new signing key: (private seed, public key), both base64.
pub fn keygen() -> (String, String) {
    // Two random v4 UUIDs give 32 bytes from the operating system's generator.
    let mut seed = [0u8; 32];
    seed[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    seed[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    let key = SigningKey::from_bytes(&seed);
    (B64.encode(seed), B64.encode(key.verifying_key().as_bytes()))
}

fn signing_key(seed_b64: &str) -> Result<SigningKey, AttestError> {
    let bytes = B64
        .decode(seed_b64.trim())
        .map_err(|e| AttestError::Key(e.to_string()))?;
    let seed: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AttestError::Key("the signing key must be 32 bytes".into()))?;
    Ok(SigningKey::from_bytes(&seed))
}

fn verifying_key(public_b64: &str) -> Result<VerifyingKey, AttestError> {
    let bytes = B64
        .decode(public_b64.trim())
        .map_err(|e| AttestError::Key(e.to_string()))?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| AttestError::Key("the public key must be 32 bytes".into()))?;
    VerifyingKey::from_bytes(&key).map_err(|e| AttestError::Key(e.to_string()))
}

/// DSSE pre-authentication encoding: what is actually signed.
fn pae(payload_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "DSSEv1 {} {} {} ",
        payload_type.len(),
        payload_type,
        payload.len()
    )
    .into_bytes();
    out.extend_from_slice(payload);
    out
}

fn key_id(public: &VerifyingKey) -> String {
    let digest = Sha256::digest(public.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The in-toto Statement for `subject_commit` with `predicate`.
pub fn statement(subject_name: &str, subject_commit: &str, predicate: Value) -> Value {
    json!({
        "_type": "https://in-toto.io/Statement/v1",
        "subject": [{ "name": subject_name, "digest": { "gitCommit": subject_commit } }],
        "predicateType": PREDICATE_TYPE,
        "predicate": predicate,
    })
}

/// Signs `statement` into a DSSE envelope.
pub fn sign(statement: &Value, seed_b64: &str) -> Result<Value, AttestError> {
    let key = signing_key(seed_b64)?;
    let payload =
        serde_json::to_vec(statement).map_err(|e| AttestError::Envelope(e.to_string()))?;
    let sig: Signature = key.sign(&pae(PAYLOAD_TYPE, &payload));
    Ok(json!({
        "payloadType": PAYLOAD_TYPE,
        "payload": B64.encode(&payload),
        "signatures": [{ "keyid": key_id(&key.verifying_key()), "sig": B64.encode(sig.to_bytes()) }],
    }))
}

/// Checks the envelope's signature and returns the statement it carries.
pub fn verify(envelope: &Value, public_b64: &str) -> Result<Value, AttestError> {
    let key = verifying_key(public_b64)?;
    let bad = |m: &str| AttestError::Envelope(m.to_owned());
    let payload_type = envelope["payloadType"]
        .as_str()
        .ok_or_else(|| bad("no payloadType"))?;
    let payload = B64
        .decode(
            envelope["payload"]
                .as_str()
                .ok_or_else(|| bad("no payload"))?,
        )
        .map_err(|e| bad(&e.to_string()))?;
    let pae = pae(payload_type, &payload);
    let valid = envelope["signatures"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|s| {
            s["sig"]
                .as_str()
                .and_then(|b| B64.decode(b).ok())
                .and_then(|b| <[u8; 64]>::try_from(b).ok())
                .is_some_and(|b| key.verify(&pae, &Signature::from_bytes(&b)).is_ok())
        });
    if !valid {
        return Err(bad("no valid signature for this public key"));
    }
    serde_json::from_slice(&payload).map_err(|e| bad(&e.to_string()))
}

/// The facts of a run for its attestation: authors (agent and models per
/// role), checks and their results, approvals, and the report's verdict.
pub async fn predicate(
    store: &attestmr_core::Store,
    data_dir: &std::path::Path,
    run: &attestmr_core::Run,
    config: &attestmr_core::Config,
) -> Result<Value, crate::ForgeError> {
    use attestmr_core::StepKind;
    let err = |e: &dyn std::fmt::Display| crate::ForgeError::Config(e.to_string());
    let usage: Vec<attestmr_core::UsageRecord> = store
        .events_of_kind(run.id, attestmr_core::store::kinds::LLM_USAGE)
        .await
        .map_err(|e| err(&e))?
        .into_iter()
        .filter_map(|e| serde_json::from_value(e.payload).ok())
        .collect();
    let mut models: std::collections::BTreeMap<(String, String), (u64, u64, f64)> =
        std::collections::BTreeMap::new();
    for u in &usage {
        let e = models.entry((u.role.clone(), u.model.clone())).or_default();
        e.0 += u.input_tokens;
        e.1 += u.output_tokens;
        e.2 += u.cost.dollars();
    }
    let agent = config
        .workers
        .default
        .as_ref()
        .and_then(|n| config.workers.agents.get(n).map(|a| (n, a)));
    let spec_dir = attestmr_spec::SpecDir::new(data_dir, &run.id.to_string());
    let approval = spec_dir.approval().ok().flatten();
    let approvals: Vec<Value> = store
        .events_of_kind(run.id, APPROVED_EVENT)
        .await
        .map_err(|e| err(&e))?
        .into_iter()
        .map(|e| json!({ "by": e.payload["by"], "at": e.created_at.to_string() }))
        .collect();
    let checks: Vec<Value> = run
        .steps
        .iter()
        .map(|st| json!({ "step": st.kind.as_str(), "status": st.status, "finished": st.finished_at.map(|t| t.to_string()) }))
        .collect();
    let report = crate::step::local_report(store, data_dir, run, config)
        .await
        .ok();
    let out = |k: StepKind| {
        run.step(k)
            .and_then(|st| st.output.clone())
            .unwrap_or(Value::Null)
    };
    Ok(json!({
        "run": run.id.to_string(),
        "repository": run.repo,
        "base": run.base_ref,
        "attestmr": env!("CARGO_PKG_VERSION"),
        "authors": {
            "coding_agent": agent.map(|(name, a)| json!({ "name": name, "kind": a.kind, "model": a.model })),
            "models": models.iter().map(|((role, model), (i, o, c))| json!({ "role": role, "model": model, "input_tokens": i, "output_tokens": o, "cost_usd": c })).collect::<Vec<_>>(),
        },
        "spec": approval.map(|a| json!({ "hash": a.spec_hash, "approved_by": a.approved_by })),
        "checks": checks,
        "results": {
            "hidden_tests": out(StepKind::HiddenTests)["tests"],
            "cheating_findings": out(StepKind::CheatCheck)["findings"].as_array().map_or(0, Vec::len),
            "security_blocking": out(StepKind::Security)["blocking"],
            "review_findings": out(StepKind::Review)["findings"].as_array().map_or(0, Vec::len),
            "mutation_score": out(StepKind::Mutation)["visible"]["score"],
        },
        "report": report.map(|r| json!({ "ready": r.ready(), "blocking": r.blocking })),
        "approvals": approvals,
    }))
}

/// Change-management controls this evidence speaks to. These are pointers
/// for an auditor, not a claim of compliance.
pub const CONTROLS: &[(&str, &str)] = &[
    (
        "ISO/IEC 27001:2022 A.8.32",
        "Change management: changes are reviewed, tested and approved",
    ),
    ("ISO/IEC 27001:2022 A.8.25", "Secure development life cycle"),
    (
        "ISO/IEC 27001:2022 A.8.29",
        "Security testing in development and acceptance",
    ),
    (
        "SOC 2 CC8.1",
        "Changes are authorised, designed, tested, approved and implemented",
    ),
];

/// Everything an auditor asks about one change: the attestation's facts, the
/// team's rules and how they came out, the report, and the controls served.
pub async fn evidence(
    store: &attestmr_core::Store,
    data_dir: &std::path::Path,
    run: &attestmr_core::Run,
    config: &attestmr_core::Config,
) -> Result<(Value, String), crate::ForgeError> {
    let facts = predicate(store, data_dir, run, config).await?;
    let report = crate::step::local_report(store, data_dir, run, config)
        .await
        .ok();
    let outcomes = crate::step::rules_for(store, run, config)
        .await
        .unwrap_or_default();
    let json = json!({
        "facts": facts,
        "policy_rules": outcomes,
        "controls": CONTROLS.iter().map(|(id, what)| json!({"id": id, "about": what})).collect::<Vec<_>>(),
    });
    let mut md = format!("# Change evidence: run {}\n\n", run.id);
    md.push_str(&format!(
        "- Repository: `{}`, base `{}`\n",
        run.repo, run.base_ref
    ));
    if let Some(by) = facts["spec"]["approved_by"].as_str() {
        md.push_str(&format!(
            "- Spec approved by: {by} (hash `{}`)\n",
            facts["spec"]["hash"].as_str().unwrap_or("")
        ));
    }
    let approvers: Vec<&str> = facts["approvals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["by"].as_str())
        .collect();
    md.push_str(&format!(
        "- Merge request approved by: {}\n",
        if approvers.is_empty() {
            "nobody yet".to_owned()
        } else {
            approvers.join(", ")
        }
    ));
    if let Some(agent) = facts["authors"]["coding_agent"].as_object() {
        md.push_str(&format!(
            "- Written by: coding agent {} ({})\n",
            agent.get("name").and_then(Value::as_str).unwrap_or("?"),
            agent
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("default model")
        ));
    }
    md.push_str("\n## Checks\n\n");
    for c in facts["checks"].as_array().into_iter().flatten() {
        md.push_str(&format!(
            "- {}: {}\n",
            c["step"].as_str().unwrap_or(""),
            c["status"].as_str().unwrap_or("")
        ));
    }
    if !outcomes.is_empty() {
        md.push_str("\n## Team policy\n\n");
        for o in &outcomes {
            md.push_str(&format!(
                "- {}: {:?}{}\n",
                o.rule,
                o.state,
                if o.detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", o.detail)
                }
            ));
        }
    }
    md.push_str("\n## Controls this evidence supports\n\n");
    for (id, what) in CONTROLS {
        md.push_str(&format!("- {id}: {what}\n"));
    }
    if let Some(r) = report {
        md.push_str("\n## Report\n\n");
        md.push_str(&r.markdown);
    }
    Ok((json, md))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_and_verify_and_reject_tampering() {
        let (seed, public) = keygen();
        let st = statement(
            "git+repo@attestmr/r1",
            "a".repeat(40).as_str(),
            json!({"checks": {"review": "passed"}}),
        );
        let env = sign(&st, &seed).unwrap();
        assert_eq!(verify(&env, &public).unwrap(), st);
        let mut tampered = env.clone();
        let other = statement(
            "git+repo@attestmr/r1",
            "a".repeat(40).as_str(),
            json!({"checks": {"review": "skipped"}}),
        );
        tampered["payload"] = json!(B64.encode(serde_json::to_vec(&other).unwrap()));
        assert!(verify(&tampered, &public).is_err());
        let (_, other_public) = keygen();
        assert!(verify(&env, &other_public).is_err());
    }
}
