//! Repository statistics for `attestmr stats`: terminal tables and a
//! static, self-contained HTML page (no scripts, no external assets).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use attestmr_core::Store;
use serde::Serialize;
use time::OffsetDateTime;

use crate::capture::{repo_verdicts, POSTED_EVENT};
use crate::precision::{by_cell, wilson, Cell};
use crate::verdict::{Verdict, VerdictRecord};
use crate::LearnError;

const READY_EVENT: &str = "forge.ready";
const MR_EVENT: &str = "forge.mr";

#[derive(Debug, Clone, Serialize)]
pub struct RunStats {
    pub run: String,
    pub created: OffsetDateTime,
    pub posted: usize,
    pub proven: usize,
    pub cost_usd: f64,
    /// Seconds from run start until the merge request was marked ready.
    pub ready_after_secs: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Week {
    /// ISO week, e.g. 2026-W48.
    pub week: String,
    pub accepted: u32,
    pub dismissed: u32,
    pub precision: Option<f64>,
    pub low: f64,
    pub high: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stats {
    pub repo: String,
    /// Runs that opened a merge request.
    pub runs: Vec<RunStats>,
    pub weeks: Vec<Week>,
    pub cells: Vec<Cell>,
    pub accepted: u32,
    pub dismissed: u32,
    pub ignored: u32,
    /// Canary bugs planted in copies of changes, per defect: (planted, caught).
    pub canaries: std::collections::BTreeMap<String, (u32, u32)>,
    /// Merged changes later linked to a production incident: (linked, flagged).
    pub incidents: (u32, u32),
}

impl Stats {
    /// Share of planted canary bugs the reviewers found, with the counts.
    pub fn canary_catch_rate(&self) -> Option<(f64, u32, u32)> {
        let (planted, caught) = self
            .canaries
            .values()
            .fold((0, 0), |(p, c), (pp, cc)| (p + pp, c + cc));
        (planted > 0).then(|| (f64::from(caught) / f64::from(planted), caught, planted))
    }

    pub fn posted(&self) -> usize {
        self.runs.iter().map(|r| r.posted).sum()
    }

    /// Share of posted findings that carried a verified proof.
    pub fn proof_rate(&self) -> Option<f64> {
        let posted = self.posted();
        (posted > 0)
            .then(|| self.runs.iter().map(|r| r.proven).sum::<usize>() as f64 / posted as f64)
    }

    /// Dismissed among decided (accepted or dismissed) findings.
    pub fn false_positive_rate(&self) -> Option<f64> {
        let n = self.accepted + self.dismissed;
        (n > 0).then(|| f64::from(self.dismissed) / f64::from(n))
    }

    pub fn findings_per_mr(&self) -> Option<f64> {
        (!self.runs.is_empty()).then(|| self.posted() as f64 / self.runs.len() as f64)
    }

    pub fn cost_per_mr(&self) -> Option<f64> {
        (!self.runs.is_empty())
            .then(|| self.runs.iter().map(|r| r.cost_usd).sum::<f64>() / self.runs.len() as f64)
    }

    /// Median seconds to ready over merge requests that became ready.
    pub fn median_time_to_ready(&self) -> Option<i64> {
        let mut v: Vec<i64> = self
            .runs
            .iter()
            .filter_map(|r| r.ready_after_secs)
            .collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().filter(|_| !v.is_empty())
    }
}

fn week_of(t: OffsetDateTime) -> String {
    let (year, week, _) = t.to_iso_week_date();
    format!("{year}-W{week:02}")
}

pub fn weekly(verdicts: &[(OffsetDateTime, VerdictRecord)]) -> Vec<Week> {
    let mut by: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    for (t, v) in verdicts {
        let e = by.entry(week_of(*t)).or_default();
        match v.verdict {
            Verdict::Accepted => e.0 += 1,
            Verdict::Dismissed => e.1 += 1,
            Verdict::Ignored => {}
        }
    }
    by.into_iter()
        .map(|(week, (a, d))| {
            let (low, high) = wilson(a, a + d);
            Week {
                week,
                accepted: a,
                dismissed: d,
                precision: (a + d > 0).then(|| f64::from(a) / f64::from(a + d)),
                low,
                high,
            }
        })
        .collect()
}

pub async fn collect(store: &Store, repo: &str, min_verdicts: u32) -> Result<Stats, LearnError> {
    let verdicts = repo_verdicts(store, repo).await?;
    let mut runs = Vec::new();
    let mut canaries = std::collections::BTreeMap::new();
    let mut incidents = (0u32, 0u32);
    for (id, _, _) in store.list_runs(u32::MAX).await? {
        let run = store.load_run(id).await?;
        if run.repo != repo {
            continue;
        }
        let events = store.events(id).await?;
        let linked: Vec<_> = events
            .iter()
            .filter(|e| e.kind == crate::incidents::INCIDENT_EVENT)
            .collect();
        if !linked.is_empty() {
            incidents.0 += 1;
            if linked
                .iter()
                .any(|e| e.payload["flagged"] == serde_json::Value::Bool(true))
            {
                incidents.1 += 1;
            }
        }
        for e in events.iter().filter(|e| e.kind == "canary.result") {
            let defect = e.payload["defect"].as_str().unwrap_or("unknown").to_owned();
            let entry = canaries.entry(defect).or_insert((0u32, 0u32));
            entry.0 += 1;
            if e.payload["caught"] == serde_json::Value::Bool(true) {
                entry.1 += 1;
            }
        }
        if !events.iter().any(|e| e.kind == MR_EVENT) {
            continue;
        }
        let posted: Vec<_> = events.iter().filter(|e| e.kind == POSTED_EVENT).collect();
        let ready = events
            .iter()
            .find(|e| e.kind == READY_EVENT)
            .map(|e| (e.created_at - run.created_at).whole_seconds());
        runs.push(RunStats {
            run: id.to_string(),
            created: run.created_at,
            posted: posted.len(),
            proven: posted
                .iter()
                .filter(|e| e.payload["tier"] == "PROVEN")
                .count(),
            cost_usd: store.cost(id).await?.total.dollars(),
            ready_after_secs: ready,
        });
    }
    runs.sort_by_key(|r| r.created);
    let records: Vec<VerdictRecord> = verdicts.iter().map(|(_, v)| v.clone()).collect();
    let count = |k: Verdict| {
        u32::try_from(records.iter().filter(|v| v.verdict == k).count()).unwrap_or(u32::MAX)
    };
    Ok(Stats {
        repo: repo.to_owned(),
        weeks: weekly(&verdicts),
        cells: by_cell(&records, min_verdicts),
        accepted: count(Verdict::Accepted),
        dismissed: count(Verdict::Dismissed),
        ignored: count(Verdict::Ignored),
        runs,
        canaries,
        incidents,
    })
}

fn pct(v: Option<f64>) -> String {
    v.map(|x| format!("{:.0}%", x * 100.0))
        .unwrap_or_else(|| "n/a".into())
}

fn duration(secs: Option<i64>) -> String {
    match secs {
        Some(s) if s >= 3600 => format!("{:.1} h", s as f64 / 3600.0),
        Some(s) => format!("{} min", s / 60),
        None => "n/a".into(),
    }
}

fn table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            widths[i] = widths[i].max(c.chars().count());
        }
    }
    let line = |cells: Vec<String>| {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<w$}", w = widths[i]))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_owned()
    };
    let mut out = line(header.iter().map(|h| (*h).to_owned()).collect());
    out.push('\n');
    out.push_str(&line(widths.iter().map(|w| "-".repeat(*w)).collect()));
    out.push('\n');
    for r in rows {
        out.push_str(&line(r.clone()));
        out.push('\n');
    }
    out
}

fn cell_rows(s: &Stats) -> Vec<Vec<String>> {
    s.cells
        .iter()
        .map(|c| {
            vec![
                c.key.category.clone(),
                c.key.tier.clone(),
                c.key.model.clone(),
                c.accepted.to_string(),
                c.dismissed.to_string(),
                c.ignored.to_string(),
                if c.insufficient {
                    format!("{} (few)", pct(c.precision))
                } else {
                    pct(c.precision)
                },
                format!("{:.2}-{:.2}", c.low, c.high),
            ]
        })
        .collect()
}

const CELL_HEADER: [&str; 8] = [
    "category",
    "tier",
    "model",
    "accepted",
    "dismissed",
    "ignored",
    "precision",
    "95% CI",
];

pub fn render_text(s: &Stats) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Repository {}\n", s.repo);
    if s.incidents.0 > 0 {
        let _ = writeln!(
            out,
            "Incidents: {} of the {} merge requests later linked to a production incident had been flagged by AttestMR; {} were missed.\n",
            s.incidents.1,
            s.incidents.0,
            s.incidents.0 - s.incidents.1
        );
    }
    if let Some((rate, caught, planted)) = s.canary_catch_rate() {
        let per: Vec<String> = s
            .canaries
            .iter()
            .map(|(d, (p, c))| format!("{d} {c}/{p}"))
            .collect();
        let _ = writeln!(
            out,
            "Canary bugs: the reviewers caught {caught} of {planted} planted bugs ({:.0}%): {}\n",
            rate * 100.0,
            per.join(", ")
        );
    }
    out.push_str(&table(
        &[
            "merge requests",
            "findings/MR",
            "proof rate",
            "false positives",
            "median time to ready",
            "cost/MR",
        ],
        &[vec![
            s.runs.len().to_string(),
            s.findings_per_mr()
                .map(|v| format!("{v:.1}"))
                .unwrap_or_else(|| "n/a".into()),
            pct(s.proof_rate()),
            pct(s.false_positive_rate()),
            duration(s.median_time_to_ready()),
            s.cost_per_mr()
                .map(|v| format!("${v:.2}"))
                .unwrap_or_else(|| "n/a".into()),
        ]],
    ));
    out.push_str("\nPrecision by category, tier and model\n");
    out.push_str(&table(&CELL_HEADER, &cell_rows(s)));
    out.push_str("\nPrecision by week\n");
    let weeks: Vec<Vec<String>> = s
        .weeks
        .iter()
        .map(|w| {
            vec![
                w.week.clone(),
                w.accepted.to_string(),
                w.dismissed.to_string(),
                pct(w.precision),
            ]
        })
        .collect();
    out.push_str(&table(
        &["week", "accepted", "dismissed", "precision"],
        &weeks,
    ));
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Weekly precision as an SVG line with its confidence band.
fn precision_chart(weeks: &[Week]) -> String {
    let points: Vec<&Week> = weeks.iter().filter(|w| w.precision.is_some()).collect();
    if points.is_empty() {
        return "<p>No decided findings yet.</p>".into();
    }
    let (w, h, pad) = (640.0, 220.0, 32.0);
    let step = if points.len() > 1 {
        (w - 2.0 * pad) / (points.len() - 1) as f64
    } else {
        0.0
    };
    let x = |i: usize| pad + step * i as f64;
    let y = |v: f64| h - pad - v * (h - 2.0 * pad);
    let line: Vec<String> = points
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{:.1},{:.1}", x(i), y(p.precision.unwrap_or(0.0))))
        .collect();
    let upper: Vec<String> = points
        .iter()
        .enumerate()
        .map(|(i, p)| format!("{:.1},{:.1}", x(i), y(p.high)))
        .collect();
    let lower: Vec<String> = points
        .iter()
        .enumerate()
        .rev()
        .map(|(i, p)| format!("{:.1},{:.1}", x(i), y(p.low)))
        .collect();
    let mut svg =
        format!("<svg viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"Weekly precision\">");
    for v in [0.0, 0.5, 1.0] {
        let _ = write!(svg, "<line x1=\"{pad}\" x2=\"{}\" y1=\"{:.1}\" y2=\"{:.1}\" class=\"grid\"/><text x=\"4\" y=\"{:.1}\" class=\"axis\">{:.0}%</text>", w - pad, y(v), y(v), y(v) + 4.0, v * 100.0);
    }
    let _ = write!(
        svg,
        "<polygon points=\"{} {}\" class=\"band\"/>",
        upper.join(" "),
        lower.join(" ")
    );
    let _ = write!(
        svg,
        "<polyline points=\"{}\" class=\"line\"/>",
        line.join(" ")
    );
    for (i, p) in points.iter().enumerate() {
        let _ = write!(
            svg,
            "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"3\" class=\"dot\"><title>{}: {} ({} of {})</title></circle><text x=\"{:.1}\" y=\"{}\" class=\"axis\" text-anchor=\"middle\">{}</text>",
            x(i),
            y(p.precision.unwrap_or(0.0)),
            html_escape(&p.week),
            pct(p.precision),
            p.accepted,
            p.accepted + p.dismissed,
            x(i),
            h - 8.0,
            html_escape(&p.week)
        );
    }
    svg.push_str("</svg>");
    svg
}

fn html_table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut t = String::from("<table><thead><tr>");
    for h in header {
        let _ = write!(t, "<th>{}</th>", html_escape(h));
    }
    t.push_str("</tr></thead><tbody>");
    for r in rows {
        t.push_str("<tr>");
        for c in r {
            let _ = write!(t, "<td>{}</td>", html_escape(c));
        }
        t.push_str("</tr>");
    }
    t.push_str("</tbody></table>");
    t
}

pub fn render_html(s: &Stats) -> String {
    let tile = |label: &str, value: String| {
        format!(
            "<div class=\"tile\"><div class=\"v\">{}</div><div class=\"l\">{}</div></div>",
            html_escape(&value),
            html_escape(label)
        )
    };
    let tiles = [
        tile("merge requests", s.runs.len().to_string()),
        tile(
            "findings per MR",
            s.findings_per_mr()
                .map(|v| format!("{v:.1}"))
                .unwrap_or_else(|| "n/a".into()),
        ),
        tile("proof rate", pct(s.proof_rate())),
        tile(
            "canary bugs caught",
            s.canary_catch_rate()
                .map(|(r, c, p)| format!("{:.0}% ({c}/{p})", r * 100.0))
                .unwrap_or_else(|| "n/a".into()),
        ),
        tile("false positives", pct(s.false_positive_rate())),
        tile("median time to ready", duration(s.median_time_to_ready())),
        tile(
            "cost per MR",
            s.cost_per_mr()
                .map(|v| format!("${v:.2}"))
                .unwrap_or_else(|| "n/a".into()),
        ),
    ]
    .concat();
    let runs: Vec<Vec<String>> = s
        .runs
        .iter()
        .map(|r| {
            vec![
                r.run.clone(),
                r.created.date().to_string(),
                r.posted.to_string(),
                r.proven.to_string(),
                duration(r.ready_after_secs),
                format!("${:.2}", r.cost_usd),
            ]
        })
        .collect();
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>AttestMR stats</title><style>{CSS}</style></head><body><main>\
<h1>AttestMR review statistics</h1><p class=\"sub\">{}</p><section class=\"tiles\">{tiles}</section>\
<h2>Precision by week</h2><p class=\"sub\">Accepted among accepted and dismissed findings; the band is the 95% Wilson interval.</p>{}\
<h2>Precision by category, tier and model</h2>{}\
<h2>Merge requests</h2>{}</main></body></html>\n",
        html_escape(&s.repo),
        precision_chart(&s.weeks),
        html_table(&CELL_HEADER, &cell_rows(s)),
        html_table(&["run", "date", "findings", "proven", "time to ready", "cost"], &runs),
    )
}

const CSS: &str = ":root{color-scheme:light dark;--fg:#1d2433;--muted:#5b6475;--line:#d6dae3;--accent:#2f6fde;--band:rgba(47,111,222,.15);--bg:#fff}\
@media (prefers-color-scheme:dark){:root{--fg:#e6e9ef;--muted:#9aa3b2;--line:#353c4a;--accent:#7aa7ff;--band:rgba(122,167,255,.18);--bg:#14171d}}\
body{margin:0;background:var(--bg);color:var(--fg);font:15px/1.5 system-ui,sans-serif}main{max-width:960px;margin:0 auto;padding:32px 20px}\
h1{font-size:24px;margin:0}h2{font-size:17px;margin:32px 0 4px}.sub{color:var(--muted);margin:4px 0 12px}\
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(140px,1fr));gap:12px;margin-top:20px}.tile{border:1px solid var(--line);border-radius:8px;padding:12px}\
.tile .v{font-size:22px;font-variant-numeric:tabular-nums}.tile .l{color:var(--muted);font-size:13px}\
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}th,td{text-align:left;padding:6px 8px;border-bottom:1px solid var(--line)}th{color:var(--muted);font-weight:500}\
svg{width:100%;height:auto}.grid{stroke:var(--line)}.axis{fill:var(--muted);font-size:11px}.band{fill:var(--band)}.line{fill:none;stroke:var(--accent);stroke-width:2}.dot{fill:var(--accent)}";
