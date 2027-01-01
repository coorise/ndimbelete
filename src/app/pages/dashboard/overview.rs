use chrono::Datelike;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::app::components::ui::{Card, MultiSelect, SearchableSelect, SelectOption};
use crate::app::hooks::use_auth;
use crate::app::i18n::use_i18n;
use crate::app::lib::{
    api, format_stored_money, is_intuitive_sign, DebtVsPaidPoint, Member, OverviewStats,
    PaymentStatusSlice, PeriodSeriesPoint, PlanningPeriod,
};

fn money(v: f64) -> String {
    format!("{v:.0} €")
}

fn money2(v: f64) -> String {
    format!("{v:.2} €")
}

fn cohort_chip_class(active: bool) -> &'static str {
    if active {
        "tap-target rounded-xl bg-[var(--brand)] px-4 py-2.5 text-sm font-semibold text-white shadow-sm"
    } else {
        "tap-target rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-4 py-2.5 text-sm font-semibold text-[var(--fg)] hover:bg-[color-mix(in_srgb,var(--brand-yellow)_28%,var(--bg-elevated))]"
    }
}

#[derive(Clone)]
struct ChartTooltipState {
    title: String,
    body: String,
    x: f64,
    y: f64,
}

fn tip_from_mouse(ev: &web_sys::MouseEvent, title: String, body: String) -> ChartTooltipState {
    ChartTooltipState {
        title,
        body,
        x: f64::from(ev.client_x()) + 14.0,
        y: f64::from(ev.client_y()) + 14.0,
    }
}

#[component]
pub fn OverviewPage() -> impl IntoView {
    let i18n = use_i18n();
    let auth = use_auth();
    let current_year = chrono::Local::now().year();
    let start_year = RwSignal::new(current_year);
    let end_year = RwSignal::new(current_year);
    let member_id = RwSignal::new(String::new());
    let members = RwSignal::new(Vec::<Member>::new());
    let stats = RwSignal::new(Option::<OverviewStats>::None);
    let error = RwSignal::new(Option::<String>::None);
    let loading = RwSignal::new(true);
    let selected_period = RwSignal::new(Option::<String>::None);
    let selected_pie = RwSignal::new(Option::<String>::None);
    let tooltip = RwSignal::new(Option::<ChartTooltipState>::None);
    let debt_sign = RwSignal::new("intuitive".to_string());
    let intuitive = Signal::derive(move || is_intuitive_sign(&debt_sign.get()));
    // Cohort filter: "", "paid", "unfulfilled", "debt", "surplus"
    let status_filter = RwSignal::new(String::new());
    // Empty = whole year; otherwise planning period months (1–12) as strings.
    let period_months = RwSignal::new(Vec::<String>::new());
    let planning = RwSignal::new(Vec::<PlanningPeriod>::new());

    let reload = move || {
        let sy = start_year.get_untracked().clamp(2000, 2100);
        let ey = end_year.get_untracked().clamp(sy, (sy + 20).min(2100));
        let mid = member_id.get_untracked();
        let mid_opt = if mid.is_empty() { None } else { Some(mid) };
        let sf = status_filter.get_untracked();
        let sf_opt = if sf.is_empty() { None } else { Some(sf) };
        let mut months: Vec<i32> = period_months
            .get_untracked()
            .iter()
            .filter_map(|s| s.parse().ok())
            .filter(|m| (1..=12).contains(m))
            .collect();
        months.sort_unstable();
        months.dedup();
        loading.set(true);
        spawn_local(async move {
            for y in sy..=ey {
                let _ = api::ensure_year(y).await;
                let _ = api::recalculate_all_members(y).await;
            }
            if let Ok(list) = api::list_planning(ey).await {
                planning.set(list);
            }
            if let Ok(s) = api::get_settings().await {
                debt_sign.set(s.debt_display_sign);
            }
            let pm = if months.is_empty() {
                None
            } else {
                Some(months.as_slice())
            };
            match api::get_overview_stats(sy, Some(ey), mid_opt.as_deref(), sf_opt.as_deref(), pm).await {
                Ok(s) => {
                    stats.set(Some(s));
                    error.set(None);
                }
                Err(e) => {
                    stats.set(None);
                    error.set(Some(e));
                }
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        let _ = start_year.get();
        let _ = end_year.get();
        let _ = member_id.get();
        let _ = status_filter.get();
        let _ = period_months.get();
        selected_period.set(None);
        selected_pie.set(None);
        tooltip.set(None);
        reload();
    });

    Effect::new(move |_| {
        let session = auth.session.get();
        spawn_local(async move {
            if let Some(ref s) = session {
                if s.is_member() {
                    if let Some(ref mid) = s.member_id {
                        if let Ok(m) = api::get_member(mid).await {
                            members.set(vec![m]);
                            return;
                        }
                    }
                    members.set(Vec::new());
                    return;
                }
            }
            if let Ok(list) = api::list_members().await {
                members.set(list);
            }
        });
    });

    let member_options = Signal::derive(move || {
        let mut opts = vec![SelectOption {
            value: String::new(),
            label: i18n.t("overview.all_members"),
        }];
        for m in members.get() {
            opts.push(SelectOption {
                value: m.id,
                label: format!("{} {} ({})", m.last_name, m.first_name, m.card_number),
            });
        }
        opts
    });

    let month_options = Signal::derive(move || {
        let mut opts = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for p in planning.get() {
            if seen.insert(p.period_month) {
                opts.push(SelectOption {
                    value: p.period_month.to_string(),
                    label: format!("{} ({})", p.label, p.period_month),
                });
            }
        }
        opts
    });

    view! {
        <div class="flex min-h-0 flex-1 flex-col gap-6 overflow-y-auto pr-3 pb-4">
            <div class="shrink-0 space-y-3">
                <div>
                    <h1 class="font-display text-3xl font-semibold">{move || i18n.t("overview.title")}</h1>
                    <p class="text-[var(--muted)]">
                        {move || {
                            let sy = start_year.get();
                            let ey = end_year.get();
                            let n = period_months.get().len();
                            if sy < ey {
                                if n == 0 {
                                    format!("Indicateurs de cotisation de {sy} à {ey}.")
                                } else {
                                    format!("Indicateurs de cotisation de {sy} à {ey} ({n} mois sélectionnés).")
                                }
                            } else if n == 0 {
                                "Indicateurs de cotisation pour l'année sélectionnée.".to_string()
                            } else if n == 1 {
                                "Indicateurs de cotisation pour le mois de planning sélectionné.".to_string()
                            } else {
                                format!("Indicateurs de cotisation pour {n} mois de planning sélectionnés.")
                            }
                        }}
                    </p>
                </div>
                <div class="flex flex-row flex-wrap items-end gap-3">
                    <label class="flex flex-col gap-1 text-sm font-medium">
                        "Année début"
                        <input
                            class="tap-target w-28 rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2"
                            type="number"
                            min="2000"
                            max="2100"
                            prop:value=move || start_year.get()
                            on:input=move |ev| {
                                let raw = event_target_value(&ev);
                                if raw.len() == 4 {
                                    if let Ok(y) = raw.parse::<i32>() {
                                        if (2000..=2100).contains(&y) && y != start_year.get_untracked() {
                                            period_months.set(Vec::new());
                                            start_year.set(y);
                                            if end_year.get_untracked() < y {
                                                end_year.set(y);
                                            }
                                        }
                                    }
                                }
                            }
                            on:change=move |ev| {
                                if let Ok(y) = event_target_value(&ev).parse::<i32>() {
                                    let clamped = y.clamp(2000, 2100);
                                    period_months.set(Vec::new());
                                    start_year.set(clamped);
                                    if end_year.get_untracked() < clamped {
                                        end_year.set(clamped);
                                    }
                                }
                            }
                        />
                    </label>
                    <label class="flex flex-col gap-1 text-sm font-medium">
                        "Année fin"
                        <input
                            class="tap-target w-28 rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2"
                            type="number"
                            min="2000"
                            max="2100"
                            prop:value=move || end_year.get()
                            on:input=move |ev| {
                                let raw = event_target_value(&ev);
                                if raw.len() == 4 {
                                    if let Ok(y) = raw.parse::<i32>() {
                                        if (2000..=2100).contains(&y) && y != end_year.get_untracked() {
                                            period_months.set(Vec::new());
                                            end_year.set(y);
                                            if start_year.get_untracked() > y {
                                                start_year.set(y);
                                            }
                                        }
                                    }
                                }
                            }
                            on:change=move |ev| {
                                if let Ok(y) = event_target_value(&ev).parse::<i32>() {
                                    let clamped = y.clamp(2000, 2100);
                                    period_months.set(Vec::new());
                                    end_year.set(clamped);
                                    if start_year.get_untracked() > clamped {
                                        start_year.set(clamped);
                                    }
                                }
                            }
                        />
                    </label>
                    <MultiSelect
                        label="Mois (planning)"
                        options=month_options
                        value=period_months.into()
                        on_change=Callback::new(move |v| period_months.set(v))
                        class="w-52"
                        empty_label="Toute l'année"
                    />
                    <SearchableSelect
                        label="Membre"
                        options=member_options
                        value=member_id.into()
                        on_change=Callback::new(move |v| member_id.set(v))
                        class="min-w-[14rem] w-64 max-w-full"
                        placeholder="Tous les membres"
                        search_placeholder="Nom ou n° carte…"
                    />
                    <div class="flex flex-col gap-1">
                        <span class="text-sm font-medium">"Statut cotisation"</span>
                        <div class="flex flex-wrap gap-2">
                            <button
                                type="button"
                                class=move || cohort_chip_class(status_filter.get() == "paid")
                                on:click=move |_| {
                                    if status_filter.get_untracked() == "paid" {
                                        status_filter.set(String::new());
                                    } else {
                                        status_filter.set("paid".into());
                                    }
                                }
                            >
                                {move || {
                                    let n = stats.get().map(|s| s.paid_year_count).unwrap_or(0);
                                    if period_months.get().is_empty() {
                                        format!("Soldés ({n})")
                                    } else {
                                        format!("Payés ({n})")
                                    }
                                }}
                            </button>
                            <button
                                type="button"
                                class=move || cohort_chip_class(status_filter.get() == "unfulfilled")
                                on:click=move |_| {
                                    if status_filter.get_untracked() == "unfulfilled" {
                                        status_filter.set(String::new());
                                    } else {
                                        status_filter.set("unfulfilled".into());
                                    }
                                }
                            >
                                {move || {
                                    let n = stats.get().map(|s| s.unfulfilled_count).unwrap_or(0);
                                    if period_months.get().is_empty() {
                                        format!("Non soldés ({n})")
                                    } else {
                                        format!("Non payés ({n})")
                                    }
                                }}
                            </button>
                            <button
                                type="button"
                                class=move || cohort_chip_class(status_filter.get() == "debt")
                                on:click=move |_| {
                                    if status_filter.get_untracked() == "debt" {
                                        status_filter.set(String::new());
                                    } else {
                                        status_filter.set("debt".into());
                                    }
                                }
                            >
                                {move || {
                                    let n = stats.get().map(|s| s.with_debt_count).unwrap_or(0);
                                    format!("Avec dette ({n})")
                                }}
                            </button>
                            <button
                                type="button"
                                class=move || cohort_chip_class(status_filter.get() == "surplus")
                                on:click=move |_| {
                                    if status_filter.get_untracked() == "surplus" {
                                        status_filter.set(String::new());
                                    } else {
                                        status_filter.set("surplus".into());
                                    }
                                }
                            >
                                {move || {
                                    let n = stats.get().map(|s| s.with_surplus_count).unwrap_or(0);
                                    format!("Avec surplus ({n})")
                                }}
                            </button>
                        </div>
                    </div>
                </div>
            </div>

            <Show when=move || error.get().is_some()>
                <p class="rounded-xl bg-[color-mix(in_srgb,var(--brand-red)_12%,transparent)] px-3 py-2 text-[var(--brand-red)]" role="alert">
                    {move || error.get().unwrap_or_default()}
                </p>
            </Show>

            <Show when=move || loading.get() && stats.get().is_none()>
                <p class="text-[var(--muted)]">{move || i18n.t("common.loading")}</p>
            </Show>

            {move || {
                let intuit = intuitive.get();
                stats.get().map(|s| {
                    let by_period_bars = s.by_period.clone();
                    let pie = s.payment_status_pie.clone();
                    let debt_curve = s.debt_vs_paid.clone();
                    let no_payments = s.total_paid < 0.001;
                    // total_debt is always ≥ 0 (Excel debt magnitude). Intuitive flips display sign.
                    let debt_label = format_stored_money(s.total_debt, intuit);
                    let surplus_label = format!("{:.2}", s.total_surplus);
                    let status_pie = vec![
                        PaymentStatusSlice {
                            label: "Actifs".into(),
                            count: s.active_count,
                        },
                        PaymentStatusSlice {
                            label: "Démissionnaires".into(),
                            count: s.demissionnaire_count,
                        },
                        PaymentStatusSlice {
                            label: "Exclus".into(),
                            count: s.exclu_count,
                        },
                    ];
                    view! {
                        <div class="flex flex-col gap-6">
                            <Show when=move || no_payments>
                                <p class="rounded-xl border border-[color-mix(in_srgb,var(--brand-yellow)_50%,var(--border))] bg-[color-mix(in_srgb,var(--brand-yellow)_18%,transparent)] px-4 py-3 text-sm">
                                    "Aucun paiement dans les colonnes « payé » Excel pour " {s.year}
                                    ". Les montants dus restent calculés. Vérifiez l’import du fichier (chaque période a deux colonnes : dû puis payé)."
                                </p>
                            </Show>

                            <Card title="Payé vs Dette / Surplus (cumul)">
                                {
                                    let debt_curve_tip = debt_curve.clone();
                                    view! {
                                        <DebtVsPaidChart
                                            points=debt_curve
                                            intuitive=false
                                            on_select=Callback::new(move |(label, ev): (String, web_sys::MouseEvent)| {
                                                selected_period.set(Some(label.clone()));
                                                let body = debt_curve_tip
                                                    .iter()
                                                    .find(|p| p.label == label)
                                                    .map(|p| {
                                                        let bal = p.debt_cumulative;
                                                        let kind = if bal > 0.001 {
                                                            "Dette"
                                                        } else if bal < -0.001 {
                                                            "Surplus"
                                                        } else {
                                                            "Solde nul"
                                                        };
                                                        format!(
                                                            "{kind} : {:.2} €\nPayé cumulé : {:.2} €",
                                                            bal.abs(),
                                                            p.paid_cumulative
                                                        )
                                                    })
                                                    .unwrap_or_else(|| format!("Période {label}"));
                                                tooltip.set(Some(tip_from_mouse(&ev, label, body)));
                                            })
                                        />
                                    }
                                }
                            </Card>

                            <div class="grid gap-4 sm:grid-cols-2 xl:grid-cols-3">
                                <StatCard label="Membres".to_string() value=s.member_count.to_string() />
                                <StatCard label="Actifs".to_string() value=s.active_count.to_string() />
                                <StatCard label="Démissionnaires".to_string() value=s.demissionnaire_count.to_string() />
                                <StatCard label="Total payé".to_string() value=money(s.total_paid) />
                                <StatCard
                                    label={
                                        let n = s.period_months.len();
                                        if n == 0 {
                                            "Total dû (périodes)".to_string()
                                        } else if n == 1 {
                                            "Total dû (mois)".to_string()
                                        } else {
                                            format!("Total dû ({n} mois)")
                                        }
                                    }
                                    value=money(s.total_due)
                                />
                                <StatCard
                                    label=if s.period_months.is_empty() {
                                        "Dette restante(inclut années précédentes)".to_string()
                                    } else {
                                        "Dette à date (inclut années précédentes)".to_string()
                                    }
                                    value=format!("{debt_label} €")
                                />
                                <StatCard label="Surplus (membres en avance)".to_string() value=format!("{surplus_label} €") />
                            </div>

                            <div class="grid gap-4 lg:grid-cols-2">
                                <Card title="Paiements par période">
                                    <BarChart
                                        points=by_period_bars.clone()
                                        on_select=Callback::new(move |(label, ev): (String, web_sys::MouseEvent)| {
                                            if let Some(p) = by_period_bars.iter().find(|x| x.label == label) {
                                                selected_period.set(Some(p.label.clone()));
                                                tooltip.set(Some(tip_from_mouse(
                                                    &ev,
                                                    p.label.clone(),
                                                    format!(
                                                        "Dû {} · Payé {} · Impayé {}",
                                                        money2(p.total_due),
                                                        money2(p.total_paid),
                                                        money2(p.unpaid)
                                                    ),
                                                )));
                                            }
                                        })
                                    />
                                </Card>
                                <Card title="Statut de paiement">
                                    <PieChart
                                        slices=pie
                                        on_select=Callback::new(move |(label, ev): (String, web_sys::MouseEvent)| {
                                            selected_pie.set(Some(label.clone()));
                                            tooltip.set(Some(tip_from_mouse(
                                                &ev,
                                                label.clone(),
                                                "Filtrez Cotisations par statut de paiement.".into(),
                                            )));
                                        })
                                    />
                                </Card>
                            </div>

                            <Card title="Statut des membres">
                                <PieChart
                                    slices=status_pie
                                    on_select=Callback::new(move |(label, ev): (String, web_sys::MouseEvent)| {
                                        selected_pie.set(Some(label.clone()));
                                        tooltip.set(Some(tip_from_mouse(
                                            &ev,
                                            format!("Membres — {label}"),
                                            "Répartition des statuts pour l'année.".into(),
                                        )));
                                    })
                                />
                            </Card>

                            <Show when=move || tooltip.get().is_some()>
                                <div
                                    class="fixed z-[80] max-w-xs rounded-xl border border-[var(--brand)] bg-[var(--bg-elevated)] px-3 py-2 text-sm shadow-[var(--shadow)]"
                                    style=move || {
                                        tooltip.get().map(|t| format!("left:{}px;top:{}px", t.x, t.y)).unwrap_or_default()
                                    }
                                    on:click=move |ev| ev.stop_propagation()
                                >
                                    <div class="flex items-start justify-between gap-3">
                                        <p class="font-semibold text-[var(--brand)]">
                                            {move || tooltip.get().map(|t| t.title).unwrap_or_default()}
                                        </p>
                                        <button
                                            type="button"
                                            class="text-xs font-bold text-[var(--muted)]"
                                            on:click=move |_| {
                                                tooltip.set(None);
                                                selected_period.set(None);
                                                selected_pie.set(None);
                                            }
                                        >
                                            "✕"
                                        </button>
                                    </div>
                                    <p class="mt-1 whitespace-pre-line text-[var(--fg)]">
                                        {move || tooltip.get().map(|t| t.body).unwrap_or_default()}
                                    </p>
                                </div>
                            </Show>
                        </div>
                    }
                })
            }}
        </div>
    }
}

#[component]
fn StatCard(#[prop(into)] label: String, #[prop(into)] value: String) -> impl IntoView {
    view! {
        <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 shadow-[var(--shadow)]">
            <p class="text-sm font-medium text-[var(--muted)]">{label}</p>
            <p class="mt-2 break-all font-display text-2xl font-bold leading-tight text-[var(--brand)] sm:text-3xl">
                {value}
            </p>
        </div>
    }
}

#[component]
fn BarChart(
    points: Vec<PeriodSeriesPoint>,
    #[prop(into)] on_select: Callback<(String, web_sys::MouseEvent)>,
) -> impl IntoView {
    let max = points
        .iter()
        .map(|p| p.total_paid.max(p.total_due))
        .fold(0.0_f64, f64::max)
        .max(1.0);
    let w = 420.0_f64;
    let h = 200.0_f64;
    let n = points.len().max(1) as f64;
    let gap = w / n;
    let bar_w = gap * 0.36;

    view! {
        <svg viewBox=format!("0 0 {w} {h}") class="h-52 w-full" role="img" aria-label="Histogramme">
            // grid lines
            {(0..4).map(|i| {
                let y = 16.0 + (i as f64) * ((h - 36.0) / 3.0);
                view! {
                    <line
                        x1="8"
                        x2=(w - 8.0).to_string()
                        y1=y.to_string()
                        y2=y.to_string()
                        stroke="color-mix(in srgb, var(--fg) 10%, transparent)"
                        stroke-width="1"
                    ></line>
                }
            }).collect_view()}
            {points.into_iter().enumerate().map(|(i, p)| {
                let x0 = (i as f64) * gap + gap * 0.18;
                let paid_h = (p.total_paid / max) * (h - 40.0);
                let due_h = (p.total_due / max) * (h - 40.0);
                let label: String = p.label.chars().take(3).collect();
                let full = p.label.clone();
                let tip = format!(
                    "{} — dû {:.0} € / payé {:.0} €",
                    p.label, p.total_due, p.total_paid
                );
                view! {
                    <g
                        class="cursor-pointer"
                        on:click=move |ev| on_select.run((full.clone(), ev))
                    >
                        <title>{tip.clone()}</title>
                        <rect
                            x=x0.to_string()
                            y=(h - 24.0 - due_h).to_string()
                            width=bar_w.to_string()
                            height=due_h.max(1.0).to_string()
                            fill="color-mix(in srgb, var(--brand) 22%, transparent)"
                            rx="5"
                        ></rect>
                        <rect
                            x=(x0 + bar_w + 3.0).to_string()
                            y=(h - 24.0 - paid_h).to_string()
                            width=bar_w.to_string()
                            height=paid_h.max(0.0).to_string()
                            fill="var(--brand)"
                            rx="5"
                        ></rect>
                        <text
                            x=(x0 + bar_w).to_string()
                            y=(h - 6.0).to_string()
                            text-anchor="middle"
                            font-size="11"
                            fill="var(--muted)"
                        >
                            {label}
                        </text>
                    </g>
                }
            }).collect_view()}
        </svg>
        <p class="mt-2 text-xs text-[var(--muted)]">"Cliquez une période · clair = dû · foncé = payé"</p>
    }
}

#[component]
fn PieChart(
    slices: Vec<PaymentStatusSlice>,
    #[prop(into)] on_select: Callback<(String, web_sys::MouseEvent)>,
) -> impl IntoView {
    let total: f64 = slices.iter().map(|s| s.count as f64).sum::<f64>();
    let colors = ["#0B7A3E", "#C4A035", "#CE1126", "#4B5563"];
    let mut angle = -90.0_f64;
    let mut paths: Vec<(String, &'static str, String, i64)> = Vec::new();

    if total <= 0.0 {
        paths.push((
            "M 80 20 A 60 60 0 1 1 79.9 20 Z".to_string(),
            "#d1d5db",
            "Vide".into(),
            0,
        ));
    } else {
        for (i, s) in slices.iter().enumerate() {
            if s.count == 0 {
                continue;
            }
            let sweep = (s.count as f64 / total) * 360.0;
            let start = angle;
            angle += sweep;
            let d = if (sweep - 360.0).abs() < 0.01 {
                "M 80 20 A 60 60 0 1 1 79.9 20 Z".to_string()
            } else {
                donut_slice(80.0, 80.0, 60.0, start, angle)
            };
            paths.push((d, colors[i % colors.len()], s.label.clone(), s.count));
        }
    }

    let legend = slices.clone();

    view! {
        <div class="flex flex-wrap items-center gap-4">
            <svg viewBox="0 0 160 160" class="h-44 w-44 shrink-0" role="img" aria-label="Camembert">
                {paths.into_iter().map(|(d, color, label, count)| {
                    let lbl = label.clone();
                    view! {
                        <path
                            d=d
                            fill=color
                            class="cursor-pointer transition opacity-95 hover:opacity-100"
                            stroke="var(--bg-elevated)"
                            stroke-width="2"
                            on:click=move |ev| on_select.run((lbl.clone(), ev))
                        >
                            <title>{format!("{label} — {count}")}</title>
                        </path>
                    }
                }).collect_view()}
                <circle cx="80" cy="80" r="30" fill="var(--bg-elevated)"></circle>
                <text x="80" y="84" text-anchor="middle" font-size="12" font-weight="700" fill="var(--fg)">
                    {format!("{:.0}", total)}
                </text>
            </svg>
            <ul class="space-y-2 text-sm">
                {legend.into_iter().enumerate().map(|(i, s)| {
                    let bg = colors[i % colors.len()];
                    let lbl = s.label.clone();
                    view! {
                        <li>
                            <button
                                type="button"
                                class="flex items-center gap-2 rounded-lg px-2 py-1 hover:bg-[color-mix(in_srgb,var(--fg)_6%,transparent)]"
                                on:click=move |ev| on_select.run((lbl.clone(), ev))
                            >
                                <span class="inline-block h-3 w-3 rounded-sm" style=format!("background:{bg}")></span>
                                <span>{s.label} " — " {s.count}</span>
                            </button>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </div>
    }
}

#[component]
fn DebtVsPaidChart(
    points: Vec<DebtVsPaidPoint>,
    intuitive: bool,
    #[prop(into)] on_select: Callback<(String, web_sys::MouseEvent)>,
) -> impl IntoView {
    let raw_max = points
        .iter()
        .map(|p| p.debt_cumulative.max(p.paid_cumulative))
        .fold(0.0_f64, f64::max)
        .max(0.0);
    let raw_min = points
        .iter()
        .map(|p| p.debt_cumulative.min(p.paid_cumulative))
        .fold(0.0_f64, f64::min)
        .min(0.0);
    let pad = ((raw_max - raw_min).abs() * 0.05).max(1.0);
    let y_max = if raw_max.abs() < 0.001 && raw_min.abs() < 0.001 {
        1.0
    } else {
        raw_max + pad
    };
    let y_min = if raw_min < -0.001 {
        raw_min - pad
    } else if raw_max > 0.001 {
        0.0_f64.min(raw_min)
    } else {
        0.0
    };
    let y_min = if y_min > -0.001 && raw_min >= -0.001 {
        0.0
    } else {
        y_min
    };
    let span = (y_max - y_min).max(1.0);

    let w = 560.0_f64;
    let h = 220.0_f64;
    let n = (points.len().saturating_sub(1)).max(1) as f64;
    let x0 = 52.0_f64;
    let plot_top = 16.0_f64;
    let plot_bottom = h - 32.0;
    let plot_h = plot_bottom - plot_top;
    let plot_w = w - x0 - 14.0;
    let y_at = |v: f64| plot_bottom - ((v - y_min) / span) * plot_h;
    let zero_y = y_at(0.0);
    let show_zero = y_min < -0.001 && y_max > 0.001;

    // Intuitive: debt below 0 (red), surplus above 0 (blue).
    // Excel: debt above 0 (red), surplus below 0 (blue).
    let is_debt_display = |v: f64| -> bool {
        if intuitive {
            v < -0.001
        } else {
            v > 0.001
        }
    };

    let coords: Vec<(f64, f64)> = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let x = (i as f64 / n) * plot_w + x0;
            (x, p.debt_cumulative)
        })
        .collect();

    let mut debt_segments: Vec<String> = Vec::new();
    let mut surplus_segments: Vec<String> = Vec::new();
    let mut cur_debt: Vec<String> = Vec::new();
    let mut cur_surplus: Vec<String> = Vec::new();

    let flush = |buf: &mut Vec<String>, out: &mut Vec<String>| {
        if buf.len() >= 2 {
            out.push(buf.join(" "));
        }
        buf.clear();
    };

    for i in 0..coords.len() {
        let (x, v) = coords[i];
        let pt = format!("{x:.1},{:.1}", y_at(v));
        if is_debt_display(v) {
            if !cur_surplus.is_empty() {
                flush(&mut cur_surplus, &mut surplus_segments);
            }
            // Crossing from surplus → debt: insert zero point
            if i > 0 {
                let (x0p, v0) = coords[i - 1];
                if !is_debt_display(v0) && v0.abs() > 0.001 && v.abs() > 0.001 {
                    let t = v0 / (v0 - v);
                    let xz = x0p + t * (x - x0p);
                    let zpt = format!("{xz:.1},{zero_y:.1}");
                    cur_surplus.push(zpt.clone());
                    flush(&mut cur_surplus, &mut surplus_segments);
                    cur_debt.push(zpt);
                }
            }
            cur_debt.push(pt);
        } else if v.abs() <= 0.001 {
            // On zero: close both
            cur_debt.push(pt.clone());
            cur_surplus.push(pt);
            flush(&mut cur_debt, &mut debt_segments);
            flush(&mut cur_surplus, &mut surplus_segments);
        } else {
            if !cur_debt.is_empty() {
                flush(&mut cur_debt, &mut debt_segments);
            }
            if i > 0 {
                let (x0p, v0) = coords[i - 1];
                if is_debt_display(v0) && v0.abs() > 0.001 {
                    let t = v0 / (v0 - v);
                    let xz = x0p + t * (x - x0p);
                    let zpt = format!("{xz:.1},{zero_y:.1}");
                    cur_debt.push(zpt.clone());
                    flush(&mut cur_debt, &mut debt_segments);
                    cur_surplus.push(zpt);
                }
            }
            cur_surplus.push(pt);
        }
    }
    flush(&mut cur_debt, &mut debt_segments);
    flush(&mut cur_surplus, &mut surplus_segments);

    let paid_poly = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let x = (i as f64 / n) * plot_w + x0;
            format!("{x:.1},{:.1}", y_at(p.paid_cumulative))
        })
        .collect::<Vec<_>>()
        .join(" ");

    let y_ticks: Vec<(f64, String)> = (0..5)
        .map(|i| {
            let t = i as f64 / 4.0;
            let val = y_max - t * span;
            (y_at(val), format!("{:.0}", val))
        })
        .collect();

    view! {
        <svg viewBox=format!("0 0 {w} {h}") class="h-60 w-full" role="img" aria-label="Dette vs Payé">
            {y_ticks.into_iter().map(|(y, label)| {
                view! {
                    <g>
                        <line
                            x1="46"
                            x2=(w - 10.0).to_string()
                            y1=y.to_string()
                            y2=y.to_string()
                            stroke="color-mix(in srgb, var(--fg) 10%, transparent)"
                        ></line>
                        <text x="2" y=(y + 4.0).to_string() font-size="10" fill="var(--muted)">{label}</text>
                    </g>
                }
            }).collect_view()}
            <Show when=move || show_zero>
                <line
                    x1="46"
                    x2=(w - 10.0).to_string()
                    y1=zero_y.to_string()
                    y2=zero_y.to_string()
                    stroke="color-mix(in srgb, var(--fg) 35%, transparent)"
                    stroke-width="1.5"
                    stroke-dasharray="4 3"
                ></line>
            </Show>
            {debt_segments.into_iter().map(|pts| {
                view! {
                    <polyline
                        fill="none"
                        stroke="var(--brand-red)"
                        stroke-width="3"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                        points=pts
                    ></polyline>
                }
            }).collect_view()}
            {surplus_segments.into_iter().map(|pts| {
                view! {
                    <polyline
                        fill="none"
                        stroke="#2563eb"
                        stroke-width="3"
                        stroke-linecap="round"
                        stroke-linejoin="round"
                        points=pts
                    ></polyline>
                }
            }).collect_view()}
            <polyline
                fill="none"
                stroke="var(--brand)"
                stroke-width="3"
                stroke-linecap="round"
                stroke-linejoin="round"
                points=paid_poly
            ></polyline>
            {points.iter().enumerate().map(|(i, p)| {
                let x = (i as f64 / n) * plot_w + x0;
                let y_d = y_at(p.debt_cumulative);
                let y_p = y_at(p.paid_cumulative);
                let label = p.label.clone();
                let bal = p.debt_cumulative;
                let kind = if is_debt_display(bal) {
                    "Dette"
                } else if bal.abs() <= 0.001 {
                    "Solde nul"
                } else {
                    "Surplus"
                };
                let tip = format!(
                    "{label} — {kind} {:.2} € · Payé cumulé {:.2} €",
                    bal.abs(),
                    p.paid_cumulative
                );
                let fill = if is_debt_display(bal) {
                    "var(--brand-red)"
                } else if bal.abs() <= 0.001 {
                    "var(--muted)"
                } else {
                    "#2563eb"
                };
                let lbl = label.clone();
                let hit_y = y_d.min(y_p) - 14.0;
                let hit_h = (y_d.max(y_p) - hit_y) + 28.0;
                view! {
                    <g class="cursor-pointer" on:click=move |ev| on_select.run((lbl.clone(), ev))>
                        <title>{tip}</title>
                        <rect
                            x=(x - 16.0).to_string()
                            y=hit_y.to_string()
                            width="32"
                            height=hit_h.max(32.0).to_string()
                            fill="transparent"
                        ></rect>
                        <circle cx=x.to_string() cy=y_d.to_string() r="5.5" fill=fill stroke="var(--bg-elevated)" stroke-width="2"></circle>
                        <circle cx=x.to_string() cy=y_p.to_string() r="5.5" fill="var(--brand)" stroke="var(--bg-elevated)" stroke-width="2"></circle>
                        <text
                            x=x.to_string()
                            y=(h - 10.0).to_string()
                            text-anchor="middle"
                            font-size="11"
                            fill="var(--muted)"
                        >
                            {label.chars().take(3).collect::<String>()}
                        </text>
                    </g>
                }
            }).collect_view()}
        </svg>
        <p class="mt-2 text-xs text-[var(--muted)]">
            "Rouge = dette (> 0) · Bleu = surplus (< 0) · Vert = payé cumulé · cliquez un point pour le détail"
        </p>
    }
}

fn donut_slice(cx: f64, cy: f64, r: f64, start_deg: f64, end_deg: f64) -> String {
    let to_rad = |d: f64| d.to_radians();
    let x1 = cx + r * to_rad(start_deg).cos();
    let y1 = cy + r * to_rad(start_deg).sin();
    let x2 = cx + r * to_rad(end_deg).cos();
    let y2 = cy + r * to_rad(end_deg).sin();
    let large = if (end_deg - start_deg).abs() > 180.0 {
        1
    } else {
        0
    };
    format!("M {cx} {cy} L {x1} {y1} A {r} {r} 0 {large} 1 {x2} {y2} Z")
}
