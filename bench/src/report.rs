//! Results as a markdown table and two SVG plots.

use std::fmt::Write as _;

use crate::metrics::{Interval, Summary};
use crate::tasks::TaskSummary;

fn pct(i: Option<&Interval>) -> String {
    match i {
        Some(i) => format!(
            "{:.0}% ({:.0}–{:.0})",
            i.value * 100.0,
            i.low * 100.0,
            i.high * 100.0
        ),
        None => "—".into(),
    }
}

fn num(i: Option<&Interval>, digits: usize) -> String {
    match i {
        Some(i) => format!("{:.d$} ({:.d$}–{:.d$})", i.value, i.low, i.high, d = digits),
        None => "—".into(),
    }
}

pub fn markdown(summaries: &[Summary], tasks: &[TaskSummary], seeds: &[u64]) -> String {
    let mut md = String::new();
    let _ = writeln!(md, "# Benchmark results\n");
    let _ = writeln!(
        md,
        "Seeds: {}. Values are means with 95% bootstrap intervals over merge requests.\n",
        seeds
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    );
    if summaries.iter().any(|s| s.offline) {
        md.push_str("> Some systems ran **offline**: only the deterministic gates (cheating detector, security scanners, package checks) ran, with no model calls. Their review metrics are not comparable to online runs.\n\n");
    }
    md.push_str("| System | MRs | Catch rate | Comments/MR | False positives per clean MR | Precision | Proof validity | Cheating detected | Cost/MR (USD) | Time/MR (s) |\n|---|---|---|---|---|---|---|---|---|---|\n");
    for s in summaries {
        let _ = writeln!(
            md,
            "| {}{} | {}{} | {} | {} | {} | {} | {} | {} | {} | {} |",
            s.label,
            if s.offline { " (offline)" } else { "" },
            s.mrs,
            if s.errors > 0 {
                format!(" ({} failed)", s.errors)
            } else {
                String::new()
            },
            pct(s.catch_rate.as_ref()),
            num(s.comments_per_mr.as_ref(), 1),
            num(s.false_positives_per_clean_mr.as_ref(), 2),
            pct(s.precision.as_ref()),
            pct(s.proof_validity.as_ref()),
            pct(s.cheat_detection_rate.as_ref()),
            num(s.cost_per_mr_usd.as_ref(), 3),
            num(s.wall_secs_per_mr.as_ref(), 0),
        );
    }
    for s in summaries
        .iter()
        .filter(|s| !s.skipped.is_empty() || !s.unpriced.is_empty())
    {
        if !s.skipped.is_empty() {
            let _ = writeln!(
                md,
                "- {}: did not run {} on some MRs (see raw results).",
                s.label,
                s.skipped.join(", ")
            );
        }
        if !s.unpriced.is_empty() {
            let _ = writeln!(
                md,
                "- {}: no pricing for {}; cost figures leave them out.",
                s.label,
                s.unpriced.join(", ")
            );
        }
    }
    md.push_str("\n## Catch rate by defect type\n\n");
    let mut defects: Vec<&String> = summaries
        .iter()
        .flat_map(|s| s.catch_rate_by_defect.keys())
        .collect();
    defects.sort();
    defects.dedup();
    let _ = writeln!(
        md,
        "| Defect | {} |",
        summaries
            .iter()
            .map(|s| format!("{:?}", s.system.unwrap_or(crate::systems::System::S1)))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    let _ = writeln!(md, "|---|{}", "---|".repeat(summaries.len()));
    for d in defects {
        let _ = writeln!(
            md,
            "| {} | {} |",
            d.replace('_', " "),
            summaries
                .iter()
                .map(|s| pct(s.catch_rate_by_defect.get(d)))
                .collect::<Vec<_>>()
                .join(" | ")
        );
    }
    if !tasks.is_empty() {
        md.push_str("\n## Feature tasks\n\n| System | Tasks | Acceptance tests passed | Requirements delivered | Not-requested changes found | Cost/task (USD) |\n|---|---|---|---|---|---|\n");
        for t in tasks {
            let _ = writeln!(
                md,
                "| {} | {}{} | {} | {} | {} | {} |",
                t.label,
                t.tasks,
                if t.errors > 0 {
                    format!(" ({} failed)", t.errors)
                } else {
                    String::new()
                },
                pct(t.acceptance_pass_rate.as_ref()),
                pct(t.requirements_delivered.as_ref()),
                num(t.not_requested_per_task.as_ref(), 2),
                num(t.cost_per_task_usd.as_ref(), 3),
            );
        }
    }
    let mut models: Vec<String> = summaries
        .iter()
        .flat_map(|s| s.models.iter().cloned())
        .collect();
    models.sort();
    models.dedup();
    if !models.is_empty() {
        let _ = writeln!(md, "\nModels: {}.", models.join(", "));
    }
    md.push_str("\n![Precision against catch rate](plots/precision-vs-catch.svg)\n\n![Comments per merge request](plots/comments-per-mr.svg)\n");
    md
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

const STYLE: &str = "<style>text{font:12px system-ui,sans-serif;fill:#333}.axis{stroke:#999}.grid{stroke:#e5e5e5}.dot{fill:#2f6fde}.err{stroke:#2f6fde;stroke-width:1.5}.bar{fill:#2f6fde}@media (prefers-color-scheme:dark){text{fill:#ddd}.grid{stroke:#333}}</style>";

/// Precision (y) against catch rate (x), with both intervals as error bars.
pub fn precision_vs_catch(summaries: &[Summary]) -> String {
    let (w, h, pad) = (560.0, 420.0, 56.0);
    let x = |v: f64| pad + v * (w - 2.0 * pad);
    let y = |v: f64| h - pad - v * (h - 2.0 * pad);
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" role=\"img\" aria-label=\"Precision against catch rate per system\">{STYLE}");
    for t in [0.0, 0.25, 0.5, 0.75, 1.0] {
        let _ = write!(svg, "<line class=\"grid\" x1=\"{:.1}\" x2=\"{:.1}\" y1=\"{pad}\" y2=\"{:.1}\"/><line class=\"grid\" x1=\"{pad}\" x2=\"{:.1}\" y1=\"{:.1}\" y2=\"{:.1}\"/>", x(t), x(t), h - pad, w - pad, y(t), y(t));
        let _ = write!(svg, "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{:.0}%</text><text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{:.0}%</text>", x(t), h - pad + 18.0, t * 100.0, pad - 8.0, y(t) + 4.0, t * 100.0);
    }
    let _ = write!(
        svg,
        "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">Catch rate (injected defects)</text>",
        w / 2.0,
        h - 12.0
    );
    let _ = write!(svg, "<text transform=\"rotate(-90)\" x=\"{:.1}\" y=\"16\" text-anchor=\"middle\">Precision of posted comments</text>", -h / 2.0);
    for s in summaries {
        let (Some(c), Some(p)) = (s.catch_rate, s.precision) else {
            continue;
        };
        let name = format!("{:?}", s.system.unwrap_or(crate::systems::System::S1));
        let _ = write!(
            svg,
            "<line class=\"err\" x1=\"{:.1}\" x2=\"{:.1}\" y1=\"{:.1}\" y2=\"{:.1}\"/><line class=\"err\" x1=\"{:.1}\" x2=\"{:.1}\" y1=\"{:.1}\" y2=\"{:.1}\"/><circle class=\"dot\" cx=\"{:.1}\" cy=\"{:.1}\" r=\"5\"><title>{}</title></circle><text x=\"{:.1}\" y=\"{:.1}\">{}</text>",
            x(c.low), x(c.high), y(p.value), y(p.value),
            x(c.value), x(c.value), y(p.low), y(p.high),
            x(c.value), y(p.value), esc(&s.label),
            x(c.value) + 8.0, y(p.value) - 8.0, esc(&name)
        );
    }
    svg.push_str("</svg>\n");
    svg
}

/// Mean comments per merge request, with intervals.
pub fn comments_per_mr(summaries: &[Summary]) -> String {
    let rows: Vec<(&Summary, Interval)> = summaries
        .iter()
        .filter_map(|s| s.comments_per_mr.map(|i| (s, i)))
        .collect();
    let max = rows.iter().map(|(_, i)| i.high).fold(1.0_f64, f64::max);
    let (w, row, pad) = (560.0, 34.0, 180.0);
    let h = 40.0 + row * rows.len() as f64;
    let x = |v: f64| pad + v / max * (w - pad - 40.0);
    let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h:.0}\" role=\"img\" aria-label=\"Comments per merge request\">{STYLE}");
    for (k, (s, i)) in rows.iter().enumerate() {
        let top = 20.0 + row * k as f64;
        let _ = write!(
            svg,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{}</text><rect class=\"bar\" x=\"{pad}\" y=\"{:.1}\" width=\"{:.1}\" height=\"18\" rx=\"2\"><title>{:.2} ({:.2}–{:.2})</title></rect><line class=\"err\" stroke=\"#333\" x1=\"{:.1}\" x2=\"{:.1}\" y1=\"{:.1}\" y2=\"{:.1}\"/><text x=\"{:.1}\" y=\"{:.1}\">{:.1}</text>",
            pad - 8.0, top + 13.0, esc(&s.label),
            top, (x(i.value) - pad).max(1.0), i.value, i.low, i.high,
            x(i.low), x(i.high), top + 9.0, top + 9.0,
            x(i.high) + 6.0, top + 13.0, i.value
        );
    }
    svg.push_str("</svg>\n");
    svg
}
