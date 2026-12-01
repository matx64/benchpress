//! Server-rendered HTML pages.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum_extra::extract::CookieJar;
use axum_extra::extract::cookie::{Cookie, SameSite};
use benchpress_core::format::duration_ms;
use benchpress_core::hardware::{cpu_family, memory_bucket};
use benchpress_core::suite::scenario_label;
use benchpress_core::{RegisteredSuite, Tier};
use minijinja::Value;
use serde_json::{Map, json};
use sha2::{Digest, Sha256};

use crate::charts::{self, Bar, Mirrored};
use crate::stats::{self, ConfigKey, ConfigStats, Filter, Snapshot};
use crate::{AppState, assets, db, og};

type Q = Query<HashMap<String, String>>;

const HEADLINE: &str = "clean-release";
const PAGE_SIZE: usize = 25;
const RESULTS_LIMIT: usize = 50;

/// Page routes.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(home))
        .route("/machines", get(machines))
        .route("/r/{id}", get(result))
        .route("/r/{id}/og.png", get(og_image))
        .route("/compare", get(compare))
        .route("/insights/edit-loop", get(insights_edit_loop))
        .route("/insights/parallelism", get(insights_parallelism))
        .route("/insights/memory", get(moved("/insights/parallelism")))
        .route("/insights/cores", get(moved("/insights/parallelism")))
        .route("/suites", get(suites))
        .route("/about", get(about))
        .route("/start", get(start))
        .route("/theme", get(theme))
}

struct Page<'a> {
    state: &'a AppState,
    jar: &'a CookieJar,
    headers: &'a HeaderMap,
}

impl Page<'_> {
    fn base(
        &self,
        title: &str,
        description: &str,
        path: &str,
        nav: &str,
    ) -> Map<String, serde_json::Value> {
        let theme = self
            .jar
            .get("theme")
            .map(|c| c.value().to_owned())
            .filter(|t| t == "light" || t == "dark");
        let snap = self.state.snap();
        let mut m = Map::new();
        m.insert("title".into(), title.into());
        m.insert("description".into(), description.into());
        m.insert("path".into(), path.into());
        m.insert("nav".into(), nav.into());
        m.insert("theme".into(), theme.into());
        m.insert("seed".into(), snap.rows.iter().any(|r| r.seed).into());
        m.insert("css".into(), assets::url("app.css").into());
        m.insert(
            "font".into(),
            assets::url("fonts/archivo-latin-variable.woff2").into(),
        );
        m
    }

    fn render(&self, template: &str, ctx: &Map<String, serde_json::Value>) -> Response {
        self.render_status(StatusCode::OK, template, ctx)
    }

    fn render_status(
        &self,
        status: StatusCode,
        template: &str,
        ctx: &Map<String, serde_json::Value>,
    ) -> Response {
        match self
            .state
            .views
            .render(template, Value::from(minijinja::value::Serde(&ctx)))
        {
            Ok(html) => html_response(status, html, self.headers),
            Err(e) => {
                tracing::error!(error = %e, template, "render failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The page could not be rendered.",
                )
                    .into_response()
            }
        }
    }
}

fn html_response(status: StatusCode, html: String, headers: &HeaderMap) -> Response {
    let etag = format!(
        "W/\"{}\"",
        hex::encode(&Sha256::digest(html.as_bytes())[..8])
    );
    if status == StatusCode::OK
        && headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            == Some(etag.as_str())
    {
        return (StatusCode::NOT_MODIFIED, [(header::ETAG, etag)]).into_response();
    }
    let mut res = (status, html).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    h.insert(header::VARY, HeaderValue::from_static("Cookie"));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    res
}

fn count_range(counts: impl Iterator<Item = usize> + Clone) -> Option<String> {
    let (lo, hi) = (counts.clone().min()?, counts.max()?);
    Some(if lo == hi {
        lo.to_string()
    } else {
        format!("{lo} to {hi}")
    })
}

fn tier_json(t: Tier) -> serde_json::Value {
    json!({ "id": t.as_str(), "label": t.label() })
}

fn suite_json(s: &RegisteredSuite, n: usize) -> serde_json::Value {
    let m = &s.manifest;
    let runs = count_range(m.scenarios.iter().map(|sc| sc.run_count(&m.runs) as usize))
        .unwrap_or_else(|| m.runs.count.to_string());
    json!({
        "id": m.id, "version": m.version, "key": m.key(), "tier": tier_json(m.tier), "display_name": m.display_name,
        "description": m.description, "project": m.project(), "repo": m.source.repo, "commit": m.source.commit,
        "commit_short": &m.source.commit[..7], "archive_url": m.source.archive_url(), "archive_sha256": m.source.archive_sha256,
        "toolchain": m.toolchain.channel, "hash": s.hash, "runs": runs, "disk_gb": m.requirements.disk_gb,
        "minutes": format!("{} to {} minutes", m.requirements.estimated_minutes.min, m.requirements.estimated_minutes.max),
        "build_args": m.build.cargo_args().join(" "),
        "scenarios": m.scenarios.iter().map(|sc| json!({
            "id": sc.id, "label": sc.label(), "kind": match sc.kind { benchpress_core::suite::ScenarioKind::Clean => "clean", benchpress_core::suite::ScenarioKind::Incremental => "incremental" },
            "args": sc.args.join(" "), "touch": sc.touch,
        })).collect::<Vec<_>>(),
        "n": n,
    })
}

/// Resolve `suite` query values like `rust-standard` or `rust-standard@1`; default is the standard tier.
fn pick_suite<'a>(state: &'a AppState, q: Option<&String>) -> &'a RegisteredSuite {
    let reg = &state.registry;
    q.and_then(|s| match s.split_once('@') {
        Some((id, v)) => v.parse().ok().and_then(|v| reg.get(id, v)),
        None => reg.latest(s),
    })
    .or_else(|| reg.by_tier(Tier::Standard))
    .or_else(|| reg.latest_all().into_iter().next())
    .expect("at least one builtin suite")
}

fn config_href(suite: &RegisteredSuite, scenario: &str, k: &ConfigKey) -> String {
    format!(
        "/machines?suite={}&scenario={}&cpu={}&ram={}&os={}",
        enc(&suite.manifest.key()),
        enc(scenario),
        enc(&k.cpu_family),
        k.mem_gb,
        enc(&k.os_name)
    )
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'@') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

fn config_json(
    c: &ConfigStats,
    scale: u64,
    suite: &RegisteredSuite,
    scenario: &str,
    flagged: bool,
) -> serde_json::Value {
    let href = config_href(suite, scenario, &c.key);
    json!({
        "cpu": c.key.cpu_family, "mem_gb": c.key.mem_gb, "os": c.key.os_name, "n": c.n,
        "median": duration_ms(c.median), "p25": duration_ms(c.p25), "p75": duration_ms(c.p75),
        "range_bar": charts::range_bar(c.p25, c.median, c.p75, scale), "token": c.key.token(),
        "families": c.families.join(", "), "href": if flagged { href + "&flagged=1" } else { href },
        "single": if c.n == 1 { c.result_ids.first().cloned() } else { None },
    })
}

fn latest_json(snap: &Snapshot, state: &AppState, limit: usize) -> Vec<serde_json::Value> {
    snap.rows
        .iter()
        .take(limit)
        .map(|r| {
            let suite = state.registry.get(&r.suite_id, r.suite_version);
            let s = r.scenario(HEADLINE).or(r.scenarios.first());
            json!({
                "id": r.id,
                "machine": ([r.machine_name(), Some(r.cpu_family.clone()), Some(format!("{} GB", r.mem_gb))].into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                "os": r.os_name, "tier": suite.map(|s| tier_json(s.manifest.tier)),
                "time": s.map(|s| duration_ms(s.median_wall_ms)), "scenario": s.map(|s| scenario_label(&s.scenario_id)),
                "date": r.created_at.get(..10), "excluded": r.excluded || s.is_some_and(db::ScenarioRow::noisy),
            })
        })
        .collect()
}

async fn home(State(state): State<Arc<AppState>>, jar: CookieJar, headers: HeaderMap) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suite = pick_suite(&state, None);
    let m = &suite.manifest;
    let configs = snap.configs(&m.id, m.version, HEADLINE, &Filter::default());
    let bars: Vec<Bar> = configs
        .iter()
        .take(10)
        .map(|c| Bar {
            label: c.key.cpu_family.clone(),
            sublabel: format!("{} GB · {}", c.key.mem_gb, c.key.os_name),
            value_ms: c.median,
            href: Some(c.result_ids.first().filter(|_| c.n == 1).map_or_else(
                || config_href(suite, HEADLINE, &c.key),
                |id| format!("/r/{id}"),
            )),
            note: if c.n == 1 {
                "1 result".into()
            } else {
                format!("{} results", c.n)
            },
        })
        .collect();
    let chart = (!bars.is_empty()).then(|| {
        charts::ranked_bars(
            "Fastest machines",
            "Median clean release build time per configuration",
            &bars,
        )
    });
    let tiers: Vec<_> = state
        .registry
        .latest_all()
        .into_iter()
        .map(|s| {
            suite_json(
                s,
                snap.rows
                    .iter()
                    .filter(|r| {
                        r.suite_id == s.manifest.id && r.suite_version == s.manifest.version
                    })
                    .count(),
            )
        })
        .collect();
    let mut ctx = p.base(
        "Benchpress",
        "Benchpress times real builds on your machine and shows how it compares with others.",
        "/",
        "home",
    );
    ctx.insert("chart".into(), chart.into());
    ctx.insert(
        "suite".into(),
        suite_json(suite, configs.iter().map(|c| c.n).sum()),
    );
    ctx.insert("tiers".into(), tiers.into());
    ctx.insert("latest".into(), latest_json(&snap, &state, 8).into());
    ctx.insert("total".into(), snap.rows.len().into());
    p.render("home.html", &ctx)
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Median,
    N,
    Cpu,
    Ram,
}

async fn machines(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Q,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suite = pick_suite(&state, q.get("suite"));
    let m = &suite.manifest;
    let scenario = q
        .get("scenario")
        .filter(|s| m.scenario(s).is_some())
        .cloned()
        .unwrap_or_else(|| HEADLINE.into());
    let nonempty = |k: &str| q.get(k).filter(|v| !v.is_empty()).cloned();
    let filter = Filter {
        os: nonempty("os"),
        vendor: nonempty("vendor"),
        mem_gb: nonempty("ram").and_then(|v| v.parse().ok()),
        form_factor: nonempty("form"),
        include_flagged: q.get("flagged").is_some_and(|v| v == "1" || v == "on"),
    };
    let cpu = nonempty("cpu");
    let configs_for = |filter: &Filter| -> Vec<ConfigStats> {
        snap.configs(&m.id, m.version, &scenario, filter)
            .into_iter()
            .filter(|c| cpu.as_ref().is_none_or(|f| &c.key.cpu_family == f))
            .collect()
    };
    let mut configs = configs_for(&filter);
    let hidden = if filter.include_flagged {
        0
    } else {
        let all: usize = configs_for(&Filter {
            include_flagged: true,
            ..filter.clone()
        })
        .iter()
        .map(|c| c.n)
        .sum();
        all - configs.iter().map(|c| c.n).sum::<usize>()
    };
    let sort = match q.get("sort").map(String::as_str) {
        Some("n") => Sort::N,
        Some("cpu") => Sort::Cpu,
        Some("ram") => Sort::Ram,
        _ => Sort::Median,
    };
    let desc = q.get("dir").is_some_and(|d| d == "desc");
    configs.sort_by(|a, b| {
        let o = match sort {
            Sort::Median => a.median.cmp(&b.median),
            Sort::N => a.n.cmp(&b.n),
            Sort::Cpu => a.key.cpu_family.cmp(&b.key.cpu_family),
            Sort::Ram => a.key.mem_gb.cmp(&b.key.mem_gb),
        }
        .then_with(|| a.median.cmp(&b.median));
        if desc { o.reverse() } else { o }
    });
    let scale = configs.iter().map(|c| c.p75).max().unwrap_or(1);
    let pages = configs.len().div_ceil(PAGE_SIZE).max(1);
    let page = q
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, pages);
    let rows: Vec<_> = configs
        .iter()
        .skip((page - 1) * PAGE_SIZE)
        .take(PAGE_SIZE)
        .map(|c| config_json(c, scale, suite, &scenario, filter.include_flagged))
        .collect();

    let suite_rows: Vec<_> = snap
        .rows
        .iter()
        .filter(|r| r.suite_id == m.id && r.suite_version == m.version)
        .collect();
    let distinct = |f: &dyn Fn(&&db::ResultRow) -> Option<String>| -> Vec<String> {
        suite_rows
            .iter()
            .filter_map(f)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let mut rams: Vec<u32> = suite_rows
        .iter()
        .map(|r| r.mem_gb)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    rams.sort_unstable();
    let mut qs: BTreeMap<String, String> = q
        .iter()
        .filter(|(k, v)| !v.is_empty() && *k != "page" && *k != "sort" && *k != "dir")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    qs.insert("suite".into(), m.key());
    qs.insert("scenario".into(), scenario.clone());
    let flagged_qs = {
        let mut f = qs.clone();
        f.insert("flagged".into(), "1".into());
        f.iter()
            .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
            .collect::<Vec<_>>()
            .join("&")
    };
    let base_qs: String = qs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");
    let sort_link = |key: &str, default_desc: bool| {
        let is_current = match key {
            "median" => sort == Sort::Median,
            "n" => sort == Sort::N,
            "cpu" => sort == Sort::Cpu,
            _ => sort == Sort::Ram,
        };
        let dir = if is_current {
            if desc { "asc" } else { "desc" }
        } else if default_desc {
            "desc"
        } else {
            "asc"
        };
        json!({
            "href": format!("/machines?{base_qs}&sort={key}&dir={dir}"),
            "aria": if is_current { if desc { "descending" } else { "ascending" } } else { "none" },
        })
    };
    let mut ctx = p.base(
        "Machines",
        &format!("Compare {} build times by CPU, RAM and OS.", m.project()),
        "/machines",
        "machines",
    );
    ctx.insert("suite".into(), suite_json(suite, suite_rows.len()));
    ctx.insert("suites".into(), state.registry.all().filter(|s| {
        let k = &s.manifest;
        k.key() == m.key()
            || state.registry.latest(&k.id).is_some_and(|l| l.manifest.version == k.version)
            || snap.rows.iter().any(|r| r.suite_id == k.id && r.suite_version == k.version)
    }).map(|s| json!({"key": s.manifest.key(), "label": format!("{} · {}@{}", s.manifest.display_name, s.manifest.project(), s.manifest.version)})).collect::<Vec<_>>().into());
    ctx.insert("scenario".into(), scenario.clone().into());
    ctx.insert("scenario_label".into(), scenario_label(&scenario).into());
    ctx.insert(
        "scenarios".into(),
        m.scenarios
            .iter()
            .map(|s| json!({"id": s.id, "label": s.label()}))
            .collect::<Vec<_>>()
            .into(),
    );
    ctx.insert("oses".into(), distinct(&|r| Some(r.os_name.clone())).into());
    ctx.insert("vendors".into(), distinct(&|r| r.cpu_vendor.clone()).into());
    ctx.insert("forms".into(), distinct(&|r| r.form_factor.clone()).into());
    ctx.insert("rams".into(), rams.into());
    ctx.insert("q".into(), json!({
        "os": filter.os, "vendor": filter.vendor, "ram": filter.mem_gb, "form": filter.form_factor,
        "flagged": filter.include_flagged, "cpu": cpu,
    }));
    ctx.insert("rows".into(), rows.into());
    if cpu.is_some() {
        let mut results: Vec<_> = configs
            .iter()
            .flat_map(|c| &c.result_ids)
            .filter_map(|id| snap.row(id))
            .collect();
        results.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        ctx.insert("results_total".into(), results.len().into());
        ctx.insert(
            "results_list".into(),
            results
                .iter()
                .take(RESULTS_LIMIT)
                .map(|r| {
                    let s = r.scenario(&scenario);
                    json!({
                        "id": r.id, "date": r.created_at.get(..10),
                        "machine": r.machine_name().into_iter().chain([r.memory_label()]).collect::<Vec<_>>().join(" · "),
                        "os": r.os_name, "time": s.map(|s| duration_ms(s.median_wall_ms)),
                        "flagged": r.excluded || s.is_some_and(db::ScenarioRow::noisy),
                    })
                })
                .collect::<Vec<_>>()
                .into(),
        );
    }
    ctx.insert("hidden".into(), hidden.into());
    ctx.insert(
        "flagged_href".into(),
        format!("/machines?{flagged_qs}").into(),
    );
    ctx.insert("count".into(), configs.len().into());
    ctx.insert(
        "results".into(),
        configs.iter().map(|c| c.n).sum::<usize>().into(),
    );
    ctx.insert("sort".into(), json!({
        "median": sort_link("median", false), "n": sort_link("n", true), "cpu": sort_link("cpu", false), "ram": sort_link("ram", false),
    }));
    let page_link = |n: usize| {
        format!(
            "/machines?{base_qs}&sort={}&dir={}&page={n}",
            q.get("sort").map_or("median", String::as_str),
            if desc { "desc" } else { "asc" }
        )
    };
    ctx.insert("page".into(), json!({
        "current": page, "total": pages,
        "prev": (page > 1).then(|| page_link(page - 1)), "next": (page < pages).then(|| page_link(page + 1)),
    }));
    p.render("machines.html", &ctx)
}

fn os_label(r: &benchpress_core::BenchResult) -> String {
    let os = &r.environment.os;
    match &os.version {
        Some(v) if os.name == "Linux" => v.clone(),
        Some(v) => format!("{} {v}", os.name),
        None => os.name.clone(),
    }
}

fn power_label(r: &benchpress_core::BenchResult) -> String {
    use benchpress_core::result::PowerSource;
    let p = &r.environment.power;
    let mut s = match p.source {
        Some(PowerSource::Ac) => "AC power".to_owned(),
        Some(PowerSource::Battery) => "Battery".to_owned(),
        None => "Unknown".to_owned(),
    };
    if p.low_power_mode == Some(true) {
        s.push_str(", low power mode");
    }
    if let Some(profile) = &p.profile {
        let _ = write!(s, ", {profile} profile");
    }
    s
}

async fn result(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let stored = match db::get(&state.pool, &id).await {
        Ok(Some(s)) => s,
        Ok(None) => return not_found_page(&p),
        Err(e) => {
            tracing::error!(error = %e, "loading result");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "The result could not be loaded.",
            )
                .into_response();
        }
    };
    let r = &stored.result;
    let Some(suite) = state.registry.get(&r.suite.id, r.suite.version) else {
        return not_found_page(&p);
    };
    let m = &suite.manifest;
    let snap = state.snap();
    let mut flags = stored.flags.clone();
    if snap.row(&stored.id).is_some_and(|row| row.outlier) {
        flags.push(benchpress_core::validate::Flag::Outlier);
    }
    let headline = r
        .scenario(HEADLINE)
        .or(r.scenarios.first())
        .map(|s| s.id.clone())
        .unwrap_or_default();
    let this = r
        .scenario(&headline)
        .map_or(0, |s| s.summary.median_wall_ms);
    let own = ConfigKey {
        cpu_family: cpu_family(&r.hardware.cpu.brand),
        mem_gb: memory_bucket(r.hardware.memory.total_bytes),
        os_name: r.environment.os.name.clone(),
    };
    let others: Vec<u64> = snap
        .configs(&m.id, m.version, &headline, &Filter::default())
        .into_iter()
        .filter(|c| c.key != own)
        .map(|c| c.median)
        .collect();
    let slower = others.iter().filter(|v| **v > this).count();
    let comparison = if others.is_empty() {
        "No other configuration has run this suite yet. Others will appear here as they come in."
            .to_owned()
    } else {
        format!(
            "Faster than {slower} of {} other configurations on {} {}, each counted once at its median.",
            others.len(),
            m.project(),
            scenario_label(&headline).to_lowercase()
        )
    };
    let strip = charts::dot_strip(
        &format!(
            "{} times for {}, one dot per configuration",
            scenario_label(&headline),
            m.project()
        ),
        &others,
        Some(this),
    );
    let cpu = &r.hardware.cpu;
    let mem = &r.hardware.memory;
    let machine = r.machine_line();
    let scen: Vec<_> = r
        .scenarios
        .iter()
        .map(|s| {
            json!({
                "id": s.id, "label": scenario_label(&s.id), "median": duration_ms(s.summary.median_wall_ms),
                "min": duration_ms(s.summary.min_wall_ms), "max": duration_ms(s.summary.max_wall_ms),
                "cv": format!("{:.1}%", s.summary.cv * 100.0),
                "threads": s.cpu_util().map(|u| format!("{:.1} of {}", u * f64::from(cpu.logical_cores), cpu.logical_cores)),
                "mem": benchpress_core::format::bytes(s.peak_mem_delta()),
                "swap": (s.peak_swap_delta() > 0).then(|| benchpress_core::format::bytes(s.peak_swap_delta())),
                "runs": s.runs.iter().map(|run| duration_ms(run.wall_ms)).collect::<Vec<_>>().join(", "),
            })
        })
        .collect();
    let cores = match (cpu.performance_cores, cpu.efficiency_cores) {
        (Some(pc), Some(ec)) => format!(
            "{} logical · {pc} performance, {ec} efficiency",
            cpu.logical_cores
        ),
        _ => match cpu.physical_cores {
            Some(ph) if ph != cpu.logical_cores => {
                format!("{ph} cores, {} threads", cpu.logical_cores)
            }
            _ => format!("{} cores", cpu.logical_cores),
        },
    };
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "Unknown".into());
    let env = &r.environment;
    let hw_machine = &r.hardware.machine;
    let runs = count_range(r.scenarios.iter().map(|s| s.runs.len()))
        .unwrap_or_else(|| r.settings.runs.to_string());
    let mut details = vec![
        (
            "CPU",
            [
                Some(cpu.brand.clone()),
                cpu.max_mhz
                    .map(|mhz| format!("up to {:.1} GHz", f64::from(mhz) / 1000.0)),
                cpu.l3_cache_bytes
                    .map(benchpress_core::hardware::cache_label),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
        ),
        ("Cores", cores),
        ("Memory", benchpress_core::hardware::memory_label(mem)),
        ("Machine", {
            let mut parts: Vec<String> = [
                hw_machine
                    .vendor
                    .as_deref()
                    .map(benchpress_core::hardware::tidy_vendor),
                hw_machine.family.clone(),
                hw_machine.model_id.clone(),
            ]
            .into_iter()
            .flatten()
            .collect();
            parts.dedup();
            let board = benchpress_core::hardware::machine_name(
                hw_machine.vendor.as_deref(),
                hw_machine.family.as_deref(),
                hw_machine.form_factor.as_deref(),
            )
            .is_none()
                && hw_machine.family.is_some();
            let mut s = parts.join(" · ");
            if board {
                s.push_str(" (motherboard)");
            }
            s
        }),
        (
            "Storage",
            [
                r.hardware.storage.kind.clone(),
                r.hardware.storage.model.clone(),
                r.hardware.storage.filesystem.clone(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
        ),
        ("OS", os_label(r)),
        ("Kernel", opt(&env.os.kernel)),
        ("Power", power_label(r)),
        (
            "Thermal",
            env.thermal_at_start
                .map_or("Not reported".into(), |t| format!("{t:?}").to_lowercase()),
        ),
        (
            "Virtualization",
            env.virtualization
                .clone()
                .unwrap_or_else(|| "None detected".into()),
        ),
        ("Toolchain", format!("Rust {}", m.toolchain.channel)),
        (
            "Runs",
            format!(
                "{} per scenario, {}s cooldown",
                runs, r.settings.cooldown_secs
            ),
        ),
        (
            "Shell overrides ignored",
            if env.overrides_cleared.is_empty() {
                "None".into()
            } else {
                env.overrides_cleared.join(", ")
            },
        ),
        (
            "Client",
            format!("benchpress {} · {}", r.client.version, r.client.target),
        ),
        ("Started", r.started_at.clone()),
    ];
    if let Some(linux) = &env.linux
        && let Some(g) = &linux.governor
    {
        let policy = match &linux.energy_preference {
            Some(e) => format!("{g} governor, {e}"),
            None => format!("{g} governor"),
        };
        let at = details
            .iter()
            .position(|(k, _)| *k == "Virtualization")
            .unwrap_or(details.len());
        details.insert(at, ("CPU policy", policy));
    }
    let all = Filter::default();
    let nearby: Vec<_> = {
        let mut v: Vec<_> = snap
            .rows_for(&m.id, m.version, &headline, &all)
            .filter(|row| row.id != stored.id)
            .filter_map(|row| row.scenario(&headline).map(|s| (row, s.median_wall_ms)))
            .collect();
        v.sort_by_key(|(_, t)| t.abs_diff(this));
        let mut seen = BTreeSet::new();
        v.into_iter()
            .map(|(row, t)| {
                (
                    row,
                    t,
                    format!("{} · {} GB · {}", row.cpu_family, row.mem_gb, row.os_name),
                )
            })
            .filter(|(_, _, label)| seen.insert(label.clone()))
            .take(4)
            .map(|(row, t, label)| json!({"id": row.id, "label": label, "time": duration_ms(t)}))
            .collect()
    };
    let title = format!(
        "{} · {} in {}",
        machine,
        scenario_label(&headline).to_lowercase(),
        duration_ms(this)
    );
    let mut ctx = p.base(
        &title,
        &format!(
            "{} built {} ({}) in {}. {}",
            machine,
            m.project(),
            scenario_label(&headline).to_lowercase(),
            duration_ms(this),
            comparison
        ),
        &format!("/r/{}", stored.id),
        "",
    );
    ctx.insert(
        "og_image".into(),
        format!("{}/r/{}/og.png", state.config.public_url, stored.id).into(),
    );
    ctx.insert("id".into(), stored.id.clone().into());
    ctx.insert("time".into(), duration_ms(this).into());
    ctx.insert("headline".into(), scenario_label(&headline).into());
    ctx.insert("machine".into(), machine.into());
    ctx.insert("os".into(), os_label(r).into());
    ctx.insert("suite".into(), suite_json(suite, others.len() + 1));
    ctx.insert("runs".into(), runs.into());
    ctx.insert("strip".into(), strip.into());
    ctx.insert("comparison".into(), comparison.into());
    ctx.insert("scenarios".into(), scen.into());
    ctx.insert(
        "hints".into(),
        benchpress_core::hints::hints(r, &flags).into(),
    );
    ctx.insert(
        "flags".into(),
        flags
            .iter()
            .map(|f| json!({"id": f.as_str(), "text": f.explain()}))
            .collect::<Vec<_>>()
            .into(),
    );
    ctx.insert(
        "details".into(),
        details
            .into_iter()
            .map(|(k, v)| json!({"k": k, "v": v}))
            .collect::<Vec<_>>()
            .into(),
    );
    ctx.insert("nearby".into(), nearby.into());
    ctx.insert(
        "choices".into(),
        compare_choices(&snap, suite, Some(&stored.id)),
    );
    ctx.insert(
        "date".into(),
        stored.created_at.get(..10).unwrap_or_default().into(),
    );
    p.render("result.html", &ctx)
}

async fn og_image(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Ok(Some(stored)) = db::get(&state.pool, &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(png) = state.og_cache.get(&id) {
        return png_response(png);
    }
    let snap = state.snap();
    let st = state.clone();
    let rendered =
        tokio::task::spawn_blocking(move || og::render(&st.registry, &snap, &stored)).await;
    match rendered {
        Ok(Ok(png)) => {
            let png = state.og_cache.put(&id, png);
            if matches!(db::get(&state.pool, &id).await, Ok(Some(_))) {
                png_response(png)
            } else {
                state.og_cache.forget(&id);
                StatusCode::NOT_FOUND.into_response()
            }
        }
        Ok(Err(e)) => {
            tracing::error!(error = %e, "og render failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, "og task failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn png_response(png: axum::body::Bytes) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        png,
    )
        .into_response()
}

struct Side {
    name: String,
    href: String,
    suite: (String, u32),
    medians: HashMap<String, u64>,
}

async fn resolve_side(
    state: &AppState,
    snap: &Snapshot,
    token: &str,
    suite: &RegisteredSuite,
) -> Option<Side> {
    let token = token.trim().trim_end_matches('/');
    let token = token.rsplit("/r/").next().unwrap_or(token);
    if let Some(key) = ConfigKey::parse(token) {
        let m = &suite.manifest;
        let mut medians = HashMap::new();
        for sc in &m.scenarios {
            if let Some(c) = snap
                .configs(&m.id, m.version, &sc.id, &Filter::default())
                .into_iter()
                .find(|c| c.key == key)
            {
                medians.insert(sc.id.clone(), c.median);
            }
        }
        if medians.is_empty() {
            return None;
        }
        return Some(Side {
            name: key.label(),
            href: config_href(suite, HEADLINE, &key),
            suite: (m.id.clone(), m.version),
            medians,
        });
    }
    let stored = db::get(&state.pool, token).await.ok()??;
    let r = &stored.result;
    let name = r.machine_line();
    Some(Side {
        name,
        href: format!("/r/{}", stored.id),
        suite: (r.suite.id.clone(), r.suite.version),
        medians: r
            .scenarios
            .iter()
            .map(|s| (s.id.clone(), s.summary.median_wall_ms))
            .collect(),
    })
}

fn compare_choices(
    snap: &Snapshot,
    suite: &RegisteredSuite,
    skip: Option<&str>,
) -> serde_json::Value {
    let m = &suite.manifest;
    let configs: Vec<_> = snap
        .configs(&m.id, m.version, HEADLINE, &Filter::default())
        .into_iter()
        .map(|c| {
            json!({
                "value": c.key.token(),
                "label": format!("{} ({} result{})", c.key.label(), c.n, if c.n == 1 { "" } else { "s" }),
            })
        })
        .collect();
    let results: Vec<_> = snap
        .rows
        .iter()
        .filter(|r| r.suite_id == m.id && r.suite_version == m.version && Some(r.id.as_str()) != skip)
        .map(|r| {
            let parts = [
                r.machine_name(),
                Some(r.cpu_family.clone()),
                Some(format!("{} GB", r.mem_gb)),
                Some(r.os_name.clone()),
                r.created_at.get(..10).map(str::to_owned),
                r.excluded.then(|| "flagged".to_owned()),
            ];
            json!({"value": r.id, "label": parts.into_iter().flatten().collect::<Vec<_>>().join(" · ")})
        })
        .collect();
    json!({"configs": configs, "results": results})
}

/// "B builds 34% faster on clean release (12.3s less)."
fn phrase(a: &str, b: &str, scenario: &str, ta: u64, tb: u64) -> String {
    if ta == tb {
        return format!("Both build {} in the same time.", scenario.to_lowercase());
    }
    let (fast, slow, tf, ts) = if tb < ta {
        (b, a, tb, ta)
    } else {
        (a, b, ta, tb)
    };
    let pct = (ts - tf) as f64 / ts as f64 * 100.0;
    let _ = slow;
    format!(
        "{fast} builds {pct:.0}% faster on {} ({} less).",
        scenario.to_lowercase(),
        duration_ms(ts - tf)
    )
}

async fn compare(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Q,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suite = pick_suite(&state, q.get("suite"));
    let mut ctx = p.base(
        "Compare",
        "Pick two machines or results and compare their build times side by side.",
        "/compare",
        "compare",
    );
    let choices = compare_choices(&snap, suite, None);
    let pick = |side: &str, nth: usize| {
        q.get(side).filter(|v| !v.is_empty()).cloned().or_else(|| {
            choices["configs"]
                .get(nth)
                .or_else(|| choices["results"].get(nth))
                .and_then(|o| o["value"].as_str())
                .map(str::to_owned)
        })
    };
    ctx.insert(
        "picked".into(),
        json!({"a": pick("a", 0), "b": pick("b", 1)}),
    );
    ctx.insert("suite".into(), suite_json(suite, 0));
    ctx.insert("suites".into(), insight_suites(&state));
    ctx.insert("choices".into(), choices);
    let (Some(a), Some(b)) = (
        q.get("a").filter(|v| !v.is_empty()),
        q.get("b").filter(|v| !v.is_empty()),
    ) else {
        return p.render("compare.html", &ctx);
    };
    let (sa, sb) = (
        resolve_side(&state, &snap, a, suite).await,
        resolve_side(&state, &snap, b, suite).await,
    );
    let (Some(sa), Some(sb)) = (sa, sb) else {
        ctx.insert("error".into(), "One of those results or configurations no longer exists. Pick two from the lists below.".into());
        return p.render_status(StatusCode::NOT_FOUND, "compare.html", &ctx);
    };
    if sa.suite != sb.suite {
        ctx.insert("error".into(), format!("These ran different suites ({}@{} and {}@{}). Only results from the same suite version can be compared.", sa.suite.0, sa.suite.1, sb.suite.0, sb.suite.1).into());
        return p.render_status(StatusCode::UNPROCESSABLE_ENTITY, "compare.html", &ctx);
    }
    let Some(rs) = state.registry.get(&sa.suite.0, sa.suite.1) else {
        return not_found_page(&p);
    };
    let (a_name, b_name) = if sa.name == sb.name {
        (format!("A · {}", sa.name), format!("B · {}", sb.name))
    } else {
        (sa.name.clone(), sb.name.clone())
    };
    let mut rows = Vec::new();
    let mut table = Vec::new();
    for sc in &rs.manifest.scenarios {
        let (Some(&ta), Some(&tb)) = (sa.medians.get(&sc.id), sb.medians.get(&sc.id)) else {
            continue;
        };
        rows.push(Mirrored {
            label: sc.label(),
            a: ta,
            b: tb,
        });
        let diff = ta as f64 - tb as f64;
        table.push(json!({
            "label": sc.label(), "a": duration_ms(ta), "b": duration_ms(tb),
            "pct": if ta == 0 { "0%".into() } else { format!("{:+.0}%", -diff / ta as f64 * 100.0).replace('-', "\u{2212}") },
            "secs": format!("{}{}", match tb.cmp(&ta) { std::cmp::Ordering::Greater => "+", std::cmp::Ordering::Less => "−", std::cmp::Ordering::Equal => "" }, duration_ms(ta.abs_diff(tb))),
            "b_faster": tb < ta,
        }));
    }
    let headline = rows
        .iter()
        .find(|r| r.label == scenario_label(HEADLINE))
        .or(rows.first());
    let summary = headline.map(|h| phrase(&a_name, &b_name, &h.label, h.a, h.b));
    ctx.insert("title".into(), format!("{} vs {}", sa.name, sb.name).into());
    ctx.insert("a".into(), json!({"name": a_name, "href": sa.href}));
    ctx.insert("b".into(), json!({"name": b_name, "href": sb.href}));
    if rs.manifest.key() != suite.manifest.key() {
        ctx.insert("suite".into(), suite_json(rs, 0));
        ctx.insert("choices".into(), compare_choices(&snap, rs, None));
    }
    ctx.insert(
        "chart".into(),
        charts::mirrored_bars("Median build time per scenario", &a_name, &b_name, &rows).into(),
    );
    ctx.insert("summary".into(), summary.into());
    ctx.insert("rows".into(), table.into());
    p.render("compare.html", &ctx)
}

fn insight_suites(state: &AppState) -> serde_json::Value {
    state
        .registry
        .latest_all()
        .into_iter()
        .map(|s| json!({"key": s.manifest.key(), "label": s.manifest.display_name}))
        .collect::<Vec<_>>()
        .into()
}

fn insight_scenarios(m: &benchpress_core::suite::SuiteManifest) -> Vec<&str> {
    let mut ids: Vec<&str> = m.scenarios.iter().map(|s| s.id.as_str()).collect();
    ids.sort_by_key(|id| {
        let kind = m.scenario(id).map(|s| s.kind);
        (
            *id != HEADLINE,
            kind == Some(benchpress_core::suite::ScenarioKind::Incremental),
            *id == "incremental-leaf",
        )
    });
    ids
}

fn ratio(x: f64) -> String {
    format!("{x:.1}×")
}

async fn insights_edit_loop(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Q,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suite = pick_suite(&state, q.get("suite"));
    let m = &suite.manifest;
    let ids = insight_scenarios(m);
    let matrix = snap.matrix(&m.id, m.version, &ids);
    let fastest: Vec<Option<u64>> = (0..ids.len())
        .map(|i| {
            matrix
                .iter()
                .filter_map(|r| r.cells[i])
                .map(|c| c.median_ms)
                .min()
        })
        .collect();
    let slowest: Vec<Option<u64>> = (0..ids.len())
        .map(|i| {
            matrix
                .iter()
                .filter_map(|r| r.cells[i])
                .map(|c| c.median_ms)
                .max()
        })
        .collect();
    let rows: Vec<_> = matrix
        .iter()
        .map(|r| {
            json!({
                "label": r.key.label(), "href": config_href(suite, HEADLINE, &r.key), "n": r.n,
                "cells": r.cells.iter().enumerate().map(|(i, c)| c.map(|c| {
                    let factor = c.median_ms as f64 / fastest[i].unwrap_or(1).max(1) as f64;
                    json!({
                        "time": duration_ms(c.median_ms),
                        "factor": if c.median_ms == fastest[i].unwrap_or(0) { "fastest".to_owned() } else { ratio(factor) },
                        "w": format!("{:.1}", c.median_ms as f64 / slowest[i].unwrap_or(1).max(1) as f64 * 100.0),
                    })
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let last = ids.len().saturating_sub(1);
    let complete: Vec<_> = matrix
        .iter()
        .filter_map(|r| {
            Some((
                r,
                r.cells.first()?.as_ref()?.median_ms,
                r.cells.get(last)?.as_ref()?.median_ms,
            ))
        })
        .collect();
    let spread = |pick: fn(&(&stats::MatrixRow, u64, u64)) -> u64| {
        let lo = complete.iter().map(pick).min()?;
        let hi = complete.iter().map(pick).max()?;
        (complete.len() >= 2 && lo > 0).then(|| hi as f64 / lo as f64)
    };
    let summary = match (spread(|c| c.1), spread(|c| c.2)) {
        (Some(clean), Some(edit)) => Some(format!(
            "Across {} machines, the slowest takes {} as long as the fastest on a {} build, {} {} as long on an {} build.",
            complete.len(),
            ratio(clean),
            scenario_label(ids[0]).to_lowercase(),
            if edit < clean { "but only" } else { "and" },
            ratio(edit),
            scenario_label(ids[last]).to_lowercase()
        )),
        _ => None,
    };
    let clearly_faster = |a: u64, b: u64| a + 100 < b && (a as f64) < b as f64 * 0.9;
    let reorder = complete.iter().enumerate().find_map(|(i, a)| {
        complete[i + 1..].iter().find_map(|b| {
            let (fast, slow) = if a.1 < b.1 { (a, b) } else { (b, a) };
            (fast.0.n >= 2
                && slow.0.n >= 2
                && clearly_faster(fast.1, slow.1)
                && clearly_faster(slow.2, fast.2))
            .then(|| {
                format!(
                    "{} is faster than {} on {} builds, but slower on {} builds.",
                    fast.0.key.label(),
                    slow.0.key.label(),
                    scenario_label(ids[0]).to_lowercase(),
                    scenario_label(ids[last]).to_lowercase()
                )
            })
        })
    });
    let mut ctx = p.base(
        "How much faster is a faster machine?",
        "Build times per machine for full builds and for rebuilds after a one-file change.",
        "/insights/edit-loop",
        "insights",
    );
    ctx.insert("suite".into(), suite_json(suite, 0));
    ctx.insert("suites".into(), insight_suites(&state));
    ctx.insert(
        "scenarios".into(),
        ids.iter()
            .map(|id| scenario_label(id))
            .collect::<Vec<_>>()
            .into(),
    );
    ctx.insert("rows".into(), rows.into());
    ctx.insert("summary".into(), summary.into());
    ctx.insert("reorder".into(), reorder.into());
    p.render("insights_edit_loop.html", &ctx)
}

async fn insights_parallelism(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
    Query(q): Q,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suite = pick_suite(&state, q.get("suite"));
    let m = &suite.manifest;
    let ids = insight_scenarios(m);
    let matrix = snap.matrix(&m.id, m.version, &ids);
    let rows: Vec<_> = matrix
        .iter()
        .map(|r| {
            json!({
                "label": r.key.label(), "href": config_href(suite, HEADLINE, &r.key), "threads": r.logical_cores,
                "cells": r.cells.iter().map(|c| {
                    let busy = c.and_then(|c| c.busy_threads)?;
                    let total = f64::from(r.logical_cores?.max(1));
                    Some(json!({
                        "busy": format!("{busy:.1}"),
                        "share": benchpress_core::format::percent(busy / total),
                        "w": format!("{:.1}", (busy / total * 100.0).min(100.0)),
                    }))
                }).collect::<Vec<_>>(),
            })
        })
        .collect();
    let clean = ids
        .iter()
        .filter(|id| {
            m.scenario(id)
                .is_some_and(|s| s.kind == benchpress_core::suite::ScenarioKind::Clean)
        })
        .count();
    let widest = matrix
        .iter()
        .filter(|r| {
            r.cells[..clean]
                .iter()
                .all(|c| c.is_some_and(|c| c.busy_threads.is_some()))
        })
        .max_by_key(|r| (r.logical_cores, r.n));
    let summary = widest.and_then(|r| {
        let threads = r.logical_cores?;
        let share = |b: f64| benchpress_core::format::percent(b / f64::from(threads.max(1)));
        let parts: Vec<String> = (0..clean)
            .filter_map(|i| {
                let b = r.cells[i]?.busy_threads?;
                Some(format!(
                    "{} {b:.1} ({})",
                    scenario_label(ids[i]).to_lowercase(),
                    share(b)
                ))
            })
            .collect();
        (!parts.is_empty()).then(|| {
            format!(
                "The {} has {threads} threads. On average, clean builds keep this many busy: {}.",
                r.key.cpu_family,
                parts.join(", ")
            )
        })
    });
    let memory: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let mut peaks: Vec<u64> = Vec::new();
            let mut swapped = 0;
            for r in snap.rows_for(&m.id, m.version, id, &Filter::default()) {
                let Some(s) = r.scenario(id) else { continue };
                if let Some(p) = s.peak_mem_delta {
                    peaks.push(p);
                }
                if s.peak_swap.unwrap_or(0) > 256 * 1024 * 1024 {
                    swapped += 1;
                }
            }
            if peaks.is_empty() {
                return None;
            }
            peaks.sort_unstable();
            Some(json!({
                "label": scenario_label(id),
                "median": benchpress_core::format::bytes(crate::stats::percentile(&peaks, 0.5)),
                "max": benchpress_core::format::bytes(*peaks.last().unwrap_or(&0)),
                "max_bytes": peaks.last().copied().unwrap_or(0),
                "n": peaks.len(), "swapped": swapped,
            }))
        })
        .collect();
    let mem_summary = memory
        .iter()
        .filter_map(|s| Some((s["max_bytes"].as_u64()?, s)))
        .max_by_key(|(b, _)| *b)
        .map(|(_, s)| {
            let swapped: u64 = memory.iter().filter_map(|s| s["swapped"].as_u64()).sum();
            format!(
                "The most extra memory any build used was {} ({}). {}",
                s["max"].as_str().unwrap_or_default(),
                s["label"].as_str().unwrap_or_default().to_lowercase(),
                if swapped == 0 {
                    "No result ran short of memory.".to_owned()
                } else {
                    format!("Memory ran short {swapped} times, and those builds used swap.")
                }
            )
        });
    let mut ctx = p.base(
        "Do more cores or more RAM help?",
        "How many CPU threads and how much memory each build uses.",
        "/insights/parallelism",
        "insights",
    );
    ctx.insert("suite".into(), suite_json(suite, 0));
    ctx.insert("suites".into(), insight_suites(&state));
    ctx.insert(
        "scenarios".into(),
        ids.iter()
            .map(|id| scenario_label(id))
            .collect::<Vec<_>>()
            .into(),
    );
    ctx.insert("rows".into(), rows.into());
    ctx.insert("summary".into(), summary.into());
    ctx.insert("memory".into(), memory.into());
    ctx.insert("mem_summary".into(), mem_summary.into());
    p.render("insights_parallelism.html", &ctx)
}

fn moved(
    to: &'static str,
) -> impl Fn(Query<HashMap<String, String>>) -> std::future::Ready<Redirect> + Clone {
    move |Query(q): Q| {
        let suite = q
            .get("suite")
            .map(|s| format!("?suite={}", enc(s)))
            .unwrap_or_default();
        std::future::ready(Redirect::permanent(&format!("{to}{suite}")))
    }
}

async fn suites(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let snap = state.snap();
    let suites: Vec<_> = state
        .registry
        .latest_all()
        .into_iter()
        .map(|s| {
            suite_json(
                s,
                snap.rows
                    .iter()
                    .filter(|r| {
                        r.suite_id == s.manifest.id && r.suite_version == s.manifest.version
                    })
                    .count(),
            )
        })
        .collect();
    let mut ctx = p.base(
        "Suites",
        "The pinned Rust projects, toolchains and scenarios Benchpress builds.",
        "/suites",
        "suites",
    );
    ctx.insert("suites".into(), suites.into());
    p.render("suites.html", &ctx)
}

async fn about(State(state): State<Arc<AppState>>, jar: CookieJar, headers: HeaderMap) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let mut ctx = p.base(
        "Methodology and privacy",
        "How Benchpress measures builds, what it collects and what it never does.",
        "/about",
        "about",
    );
    ctx.insert(
        "flags".into(),
        [
            benchpress_core::validate::Flag::Battery,
            benchpress_core::validate::Flag::LowPower,
            benchpress_core::validate::Flag::Virtualized,
            benchpress_core::validate::Flag::HighVariance,
            benchpress_core::validate::Flag::Outlier,
        ]
        .iter()
        .map(|f| json!({"id": f.as_str(), "text": f.explain()}))
        .collect::<Vec<_>>()
        .into(),
    );
    p.render("about.html", &ctx)
}

async fn start(State(state): State<Arc<AppState>>, jar: CookieJar, headers: HeaderMap) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    let ctx = p.base(
        "Run it now",
        "Run benchpress on Linux or an Apple Silicon Mac without installing it.",
        "/start",
        "start",
    );
    p.render("start.html", &ctx)
}

async fn theme(jar: CookieJar, Query(q): Q) -> (CookieJar, Redirect) {
    let back = q
        .get("back")
        .filter(|b| {
            b.starts_with('/')
                && !b.starts_with("//")
                && !b.contains('\\')
                && !b.chars().any(char::is_control)
        })
        .cloned()
        .unwrap_or_else(|| "/".into());
    let jar = match q.get("set").map(String::as_str) {
        Some(t @ ("light" | "dark")) => jar.add(
            Cookie::build(("theme", t.to_owned()))
                .path("/")
                .max_age(time::Duration::days(365))
                .same_site(SameSite::Lax)
                .http_only(true)
                .build(),
        ),
        _ => jar.remove(Cookie::build("theme").path("/").build()),
    };
    (jar, Redirect::to(&back))
}

fn not_found_page(p: &Page<'_>) -> Response {
    let ctx = p.base("Not found", "That page does not exist.", "", "");
    p.render_status(StatusCode::NOT_FOUND, "404.html", &ctx)
}

/// Fallback for unknown routes.
pub async fn not_found(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    headers: HeaderMap,
) -> Response {
    let p = Page {
        state: &state,
        jar: &jar,
        headers: &headers,
    };
    not_found_page(&p)
}
