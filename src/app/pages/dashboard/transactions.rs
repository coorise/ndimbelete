//! Transactions — Import bank statements (.xls/.xlsx), analyze & match members
//! (multi-level rules + agnostic AI decision model), review 4 buckets
//! (Found / To Check / Not Found / Ignored), and bulk-apply to Cotisations.

use chrono::Datelike;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

use crate::app::components::ui::{Button, ButtonVariant, Input, Modal, TabItem, Tabs};
use crate::app::hooks::use_auth;
use crate::app::lib::api;
use crate::app::lib::types::{
    AiDecisionConfigInfo, ApplyTransactionItem, BankStatementPreview, MatchedTransaction, Member,
    PlanningPeriod,
};

#[component]
pub fn TransactionsPage() -> impl IntoView {
    let auth = use_auth();
    let can_write = Signal::derive(move || {
        auth.is_founder().get()
            || auth
                .can_any(&["transactions:write", "cotisations:write", "*"])
                .get()
    });

    // Step: "import" | "review"
    let step = RwSignal::new("import".to_string());
    let full_view = RwSignal::new(false);

    let file_path = RwSignal::new(String::new());
    let selected_sheet = RwSignal::new(String::new());
    let target_year = RwSignal::new(chrono::Local::now().year());
    let preview = RwSignal::new(Option::<BankStatementPreview>::None);
    let preview_filter = RwSignal::new(String::new());
    let preview_amount_kind = RwSignal::new("all".to_string()); // "all" | "credit" | "debit"
    let col_date = RwSignal::new(String::new());
    let col_court = RwSignal::new(String::new());
    let col_type = RwSignal::new(String::new());
    let col_libelle = RwSignal::new(String::new());
    let col_valeur = RwSignal::new(String::new());
    let col_montant = RwSignal::new(String::new());
    let preview_page = RwSignal::new(1usize);
    let preview_page_size = RwSignal::new(50usize);

    let members = RwSignal::new(Vec::<Member>::new());
    let periods = RwSignal::new(Vec::<PlanningPeriod>::new());
    let ai_info = RwSignal::new(Option::<AiDecisionConfigInfo>::None);
    let ai_checking = RwSignal::new(false);
    let use_ai = RwSignal::new(true);

    let busy = RwSignal::new(false);
    let analyzing = RwSignal::new(false);
    let progress_pct = RwSignal::new(0u32);
    let progress_text = RwSignal::new(String::new());
    let apply_pct = RwSignal::new(0u32);
    let apply_text = RwSignal::new(String::new());
    let error = RwSignal::new(Option::<String>::None);
    let info = RwSignal::new(Option::<String>::None);

    // Review state
    let items = RwSignal::new(Vec::<MatchedTransaction>::new());
    let active_tab = RwSignal::new("found");
    let filter_q = RwSignal::new(String::new());
    let rev_col_date = RwSignal::new(String::new());
    let rev_col_member = RwSignal::new(String::new());
    let rev_col_period = RwSignal::new(String::new());
    let rev_col_amount = RwSignal::new(String::new());
    let rev_col_libelle = RwSignal::new(String::new());
    let rev_col_details = RwSignal::new(String::new());
    let rev_page = RwSignal::new(1usize);
    let rev_page_size = RwSignal::new(50usize);
    let apply_confirm_open = RwSignal::new(false);

    // Load members + AI config on mount
    Effect::new(move |_| {
        spawn_local(async move {
            if let Ok(list) = api::list_members().await {
                members.set(list);
            }
            if let Ok(cfg) = api::get_ai_decision_config().await {
                ai_info.set(Some(cfg));
            }
        });
    });

    // Load planning periods whenever target_year changes
    Effect::new(move |_| {
        let y = target_year.get();
        spawn_local(async move {
            if let Ok(p) = api::list_planning(y).await {
                periods.set(p);
            }
        });
    });

    // Listen to live progress events from Rust/Web
    Effect::new(move |_| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Ok(tauri) = js_sys::Reflect::get(&window, &JsValue::from_str("__TAURI__")) else {
            return;
        };
        if tauri.is_undefined() {
            return;
        }
        let Ok(event_ns) = js_sys::Reflect::get(&tauri, &JsValue::from_str("event")) else {
            return;
        };
        let Ok(listen) = js_sys::Reflect::get(&event_ns, &JsValue::from_str("listen")) else {
            return;
        };
        let Ok(listen_fn) = listen.dyn_into::<js_sys::Function>() else {
            return;
        };
        let handler = Closure::wrap(Box::new(move |ev: JsValue| {
            if let Ok(payload) = js_sys::Reflect::get(&ev, &JsValue::from_str("payload")) {
                let pct = js_sys::Reflect::get(&payload, &JsValue::from_str("percent"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as u32;
                let done = js_sys::Reflect::get(&payload, &JsValue::from_str("done"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as usize;
                let total = js_sys::Reflect::get(&payload, &JsValue::from_str("total"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as usize;
                progress_pct.set(pct.min(100));
                progress_text.set(format!("{done} / {total} opérations ({pct}%)"));
            }
        }) as Box<dyn FnMut(JsValue)>);
        let _ = listen_fn.call2(
            &event_ns,
            &JsValue::from_str("transactions://progress"),
            handler.as_ref().unchecked_ref(),
        );
        handler.forget();

        let apply_handler = Closure::wrap(Box::new(move |ev: JsValue| {
            if let Ok(payload) = js_sys::Reflect::get(&ev, &JsValue::from_str("payload")) {
                let pct = js_sys::Reflect::get(&payload, &JsValue::from_str("percent"))
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as u32;
                let phase = js_sys::Reflect::get(&payload, &JsValue::from_str("phase"))
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                apply_pct.set(pct.min(100));
                if !phase.is_empty() {
                    apply_text.set(format!("{phase} ({pct}%)"));
                }
            }
        }) as Box<dyn FnMut(JsValue)>);
        let _ = listen_fn.call2(
            &event_ns,
            &JsValue::from_str("transactions://apply-progress"),
            apply_handler.as_ref().unchecked_ref(),
        );
        apply_handler.forget();
    });

    let load_preview = move |path: String, sheet: Option<String>| {
        if path.trim().is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        info.set(None);
        spawn_local(async move {
            match api::preview_bank_statement(&path, sheet.as_deref()).await {
                Ok(p) => {
                    selected_sheet.set(p.selected_sheet.clone());
                    if let Some(y) = p.detected_year {
                        target_year.set(y);
                    }
                    preview.set(Some(p));
                    preview_filter.set(String::new());
                    preview_amount_kind.set("all".to_string());
                    col_date.set(String::new());
                    col_court.set(String::new());
                    col_type.set(String::new());
                    col_libelle.set(String::new());
                    col_valeur.set(String::new());
                    col_montant.set(String::new());
                    preview_page.set(1);
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let pick_file = move || {
        error.set(None);
        spawn_local(async move {
            if let Some(path) = api::pick_excel_file().await {
                file_path.set(path.clone());
                load_preview(path, None);
            }
        });
    };

    let run_analyze = move || {
        let Some(p) = preview.get_untracked() else {
            error.set(Some("Importez d'abord un relevé bancaire.".into()));
            return;
        };
        let y = target_year.get_untracked();
        let ai = use_ai.get_untracked();
        analyzing.set(true);
        progress_pct.set(5);
        progress_text.set(format!("0 / {} opérations (0%)", p.transactions.len()));
        error.set(None);
        info.set(None);
        spawn_local(async move {
            match api::analyze_bank_transactions(y, &p.transactions, Some(ai)).await {
                Ok(summary) => {
                    progress_pct.set(100);
                    progress_text.set(format!(
                        "{} / {} opérations (100%)",
                        summary.total, summary.total
                    ));
                    items.set(summary.items);
                    active_tab.set("found");
                    rev_page.set(1);
                    step.set("review".to_string());
                }
                Err(e) => error.set(Some(e)),
            }
            analyzing.set(false);
        });
    };

    let found_count = Signal::derive(move || items.get().iter().filter(|i| i.bucket == "found").count());
    let to_check_count = Signal::derive(move || items.get().iter().filter(|i| i.bucket == "to_check").count());
    let not_found_count = Signal::derive(move || items.get().iter().filter(|i| i.bucket == "not_found").count());
    let ignored_count = Signal::derive(move || items.get().iter().filter(|i| i.bucket == "ignored").count());
    let found_total_eur = Signal::derive(move || {
        items
            .get()
            .iter()
            .filter(|i| i.bucket == "found" && i.member_id.is_some() && i.target_period_id.is_some())
            .map(|i| i.montant)
            .sum::<f64>()
    });

    let tab_items = Signal::derive(move || {
        vec![
            TabItem {
                id: "found",
                label: format!("Trouvés ({})", found_count.get()),
            },
            TabItem {
                id: "to_check",
                label: format!("À vérifier ({})", to_check_count.get()),
            },
            TabItem {
                id: "not_found",
                label: format!("Non trouvés ({})", not_found_count.get()),
            },
            TabItem {
                id: "ignored",
                label: format!("Ignorés ({})", ignored_count.get()),
            },
        ]
    });

    let visible_items = Signal::derive(move || {
        let tab = active_tab.get();
        let q = filter_q.get().trim().to_lowercase();
        let f_date = rev_col_date.get().trim().to_lowercase();
        let f_member = rev_col_member.get().trim().to_lowercase();
        let f_period = rev_col_period.get();
        let f_amount = rev_col_amount.get();
        let f_lib = rev_col_libelle.get().trim().to_lowercase();
        let f_det = rev_col_details.get().trim().to_lowercase();
        items
            .get()
            .into_iter()
            .enumerate()
            .filter(|(_, it)| {
                if it.bucket != tab {
                    return false;
                }
                if !q.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {} {:.2}",
                        it.card_number.as_deref().unwrap_or(""),
                        it.member_name.as_deref().unwrap_or(""),
                        it.extracted_sender,
                        it.libelle_operation,
                        it.date_operation,
                        it.montant
                    )
                    .to_lowercase();
                    if !hay.contains(&q) {
                        return false;
                    }
                }
                if !f_date.is_empty() && !it.date_operation.to_lowercase().contains(&f_date) {
                    return false;
                }
                if !f_member.is_empty() {
                    let mhay = format!(
                        "{} {}",
                        it.card_number.as_deref().unwrap_or(""),
                        it.member_name.as_deref().unwrap_or("")
                    )
                    .to_lowercase();
                    if !mhay.contains(&f_member) {
                        return false;
                    }
                }
                if !f_period.is_empty() && it.target_period_id.as_deref() != Some(f_period.as_str()) {
                    return false;
                }
                if !matches_amount_filter(it.montant, &f_amount) {
                    return false;
                }
                if !f_lib.is_empty() && !it.libelle_operation.to_lowercase().contains(&f_lib) {
                    return false;
                }
                if !f_det.is_empty() && !it.details.to_lowercase().contains(&f_det) {
                    return false;
                }
                true
            })
            .collect::<Vec<_>>()
    });

    // Reset review page to 1 when switching tabs
    Effect::new(move |_| {
        let _ = active_tab.get();
        rev_page.set(1);
    });

    let confirm_apply = move || {
        apply_confirm_open.set(false);
        let y = target_year.get_untracked();
        let payload: Vec<ApplyTransactionItem> = items
            .get_untracked()
            .into_iter()
            .filter(|it| it.bucket == "found" && it.montant > 0.0)
            .filter_map(|it| {
                let mid = it.member_id?;
                let pid = it.target_period_id?;
                Some(ApplyTransactionItem {
                    member_id: mid,
                    period_id: pid,
                    amount: it.montant,
                    note: Some(format!("Virement {} ({})", it.date_operation, it.libelle_court)),
                })
            })
            .collect();

        if payload.is_empty() {
            error.set(Some("Aucune transaction validée dans l'onglet Trouvés.".into()));
            return;
        }
        busy.set(true);
        apply_pct.set(2);
        apply_text.set("Préparation de la mise à jour en masse… (2%)".into());
        error.set(None);
        info.set(None);
        spawn_local(async move {
            match api::apply_bank_transactions(y, &payload).await {
                Ok(res) => {
                    apply_pct.set(100);
                    apply_text.set(format!(
                        "{} périodes mises à jour et synchronisées (100%)",
                        res.updated_cells
                    ));
                    info.set(Some(format!(
                        "✓ {} opérations ({:.2} €) appliquées sur {} périodes de cotisation {}.",
                        res.applied_transactions, res.total_amount, res.updated_cells, y
                    )));
                }
                Err(e) => {
                    apply_pct.set(0);
                    error.set(Some(e));
                }
            }
            busy.set(false);
        });
    };

    view! {
        <div class="mx-auto flex w-full max-w-6xl flex-col gap-5 pb-10">
            <div class="flex flex-wrap items-start justify-between gap-3">
                <div>
                    <h1 class="font-display text-3xl font-semibold">"Transactions bancaires"</h1>
                    <p class="mt-1 text-sm text-[var(--muted)]">
                        "Importez un relevé bancaire, identifiez automatiquement les adhérents et appliquez les cotisations en masse."
                    </p>
                </div>
                <Show when=move || step.get() == "review">
                    <div class="flex flex-wrap gap-2">
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| step.set("import".to_string()))
                        >
                            "← Retour à l'import"
                        </Button>
                        <Show when=move || can_write.get()>
                            <Button
                                on_click=Callback::new(move |_| {
                                    if found_count.get_untracked() > 0 && !busy.get_untracked() {
                                        apply_confirm_open.set(true);
                                    }
                                })
                            >
                                {move || format!("✓ Appliquer aux cotisations {} ({})", target_year.get(), found_count.get())}
                            </Button>
                        </Show>
                    </div>
                </Show>
            </div>

            <Show when=move || error.get().is_some()>
                <div class="rounded-xl bg-[color-mix(in_srgb,var(--brand-red)_12%,transparent)] px-4 py-3 text-sm text-[var(--brand-red)]" role="alert">
                    {move || error.get().unwrap_or_default()}
                </div>
            </Show>
            <Show when=move || info.get().is_some()>
                <div class="flex flex-wrap items-center justify-between gap-3 rounded-xl bg-[color-mix(in_srgb,var(--brand)_14%,transparent)] px-4 py-3 text-sm font-medium text-[var(--brand)]">
                    <span>{move || info.get().unwrap_or_default()}</span>
                    <a
                        href="/app/cotisations"
                        class="rounded-lg bg-[var(--brand)] px-3 py-1.5 text-xs font-semibold text-white hover:brightness-110"
                    >
                        "Voir dans Cotisations →"
                    </a>
                </div>
            </Show>

            // Bulk apply progress bar (Step 2)
            <Show when=move || { step.get() == "review" && (busy.get() || apply_pct.get() > 0) }>
                <div class="space-y-1.5 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4 shadow-sm">
                    <div class="flex items-center justify-between text-xs font-medium text-[var(--muted)]">
                        <span>{move || if busy.get() { "Application en masse aux cotisations en cours…" } else { "Mise à jour en masse terminée" }}</span>
                        <span>{move || apply_text.get()}</span>
                    </div>
                    <div class="h-2.5 w-full overflow-hidden rounded-full bg-[color-mix(in_srgb,var(--fg)_10%,transparent)]">
                        <div
                            class="h-full rounded-full bg-[var(--brand)] transition-all duration-200"
                            style=move || format!("width: {}%", apply_pct.get())
                        />
                    </div>
                </div>
            </Show>

            // ── STEP 1: IMPORT & PREVIEW ────────────────────────────────────────
            <Show when=move || step.get() == "import">
                <div class="space-y-4 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 shadow-sm">
                    <div class="flex flex-wrap items-end gap-3">
                        <div class="min-w-[240px] flex-1">
                            <Input
                                label="Fichier relevé bancaire (.xls / .xlsx)"
                                placeholder="Sélectionnez un fichier Excel (ex. OPERATIONS 2026.xls)"
                                value=file_path.into()
                                on_input=Callback::new(move |v| file_path.set(v))
                            />
                        </div>
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| pick_file())
                        >
                            "Parcourir…"
                        </Button>
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| {
                                let p = file_path.get_untracked();
                                let s = selected_sheet.get_untracked();
                                load_preview(p, if s.is_empty() { None } else { Some(s) });
                            })
                        >
                            "Prévisualiser"
                        </Button>
                    </div>

                    <div class="flex flex-wrap items-end gap-4">
                        <label class="flex flex-col gap-1 text-sm font-medium">
                            "Année des cotisations"
                            <input
                                type="number"
                                min="2000"
                                max="2100"
                                class="tap-target w-28 rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2"
                                prop:value=move || target_year.get()
                                on:input=move |ev| {
                                    let raw = event_target_value(&ev);
                                    if raw.len() == 4 {
                                        if let Ok(y) = raw.parse::<i32>() {
                                            if (2000..=2100).contains(&y) {
                                                target_year.set(y);
                                            }
                                        }
                                    }
                                }
                            />
                        </label>

                        <Show when=move || preview.get().map(|p| p.sheets.len() > 1).unwrap_or(false)>
                            <label class="flex flex-col gap-1 text-sm font-medium">
                                "Feuille Excel"
                                <select
                                    class="tap-target rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2 text-sm"
                                    prop:value=move || selected_sheet.get()
                                    on:change=move |ev| {
                                        let sh = event_target_value(&ev);
                                        selected_sheet.set(sh.clone());
                                        load_preview(file_path.get_untracked(), Some(sh));
                                    }
                                >
                                    {move || {
                                        preview
                                            .get()
                                            .map(|p| p.sheets)
                                            .unwrap_or_default()
                                            .into_iter()
                                            .map(|s| {
                                                let s2 = s.clone();
                                                view! { <option value=s2>{s}</option> }
                                            })
                                            .collect_view()
                                    }}
                                </select>
                            </label>
                        </Show>

                        <div class="flex flex-wrap items-center gap-3 pb-1">
                            <label class="flex cursor-pointer items-center gap-2 text-sm font-medium">
                                <input
                                    type="checkbox"
                                    class="h-4 w-4 accent-[var(--brand)]"
                                    prop:checked=move || use_ai.get()
                                    on:change=move |ev| {
                                        if let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                            use_ai.set(el.checked());
                                        }
                                    }
                                />
                                <span class="inline-flex items-center gap-1.5">
                                    <span class=move || {
                                        match ai_info.get() {
                                            Some(ref c) if c.healthy == Some(true) => "inline-block h-2.5 w-2.5 rounded-full bg-emerald-500",
                                            Some(ref c) if c.healthy == Some(false) => "inline-block h-2.5 w-2.5 rounded-full bg-[var(--brand-red)]",
                                            Some(ref c) if c.configured => "inline-block h-2.5 w-2.5 rounded-full bg-emerald-500",
                                            _ => "inline-block h-2.5 w-2.5 rounded-full bg-amber-500",
                                        }
                                    }></span>
                                    <span>
                                        {move || {
                                            match ai_info.get() {
                                                Some(c) => format!("Arbitrage IA · {}", c.message),
                                                None => "Arbitrage IA".into(),
                                            }
                                        }}
                                    </span>
                                </span>
                            </label>
                            <button
                                type="button"
                                class="rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-2.5 py-1 text-xs font-semibold hover:bg-[color-mix(in_srgb,var(--fg)_6%,transparent)] disabled:opacity-50"
                                disabled=move || ai_checking.get()
                                on:click=move |_| {
                                    ai_checking.set(true);
                                    spawn_local(async move {
                                        if let Ok(res) = api::check_ai_decision_health().await {
                                            ai_info.set(Some(res));
                                        }
                                        ai_checking.set(false);
                                    });
                                }
                            >
                                {move || if ai_checking.get() { "Vérification…" } else { "Vérifier santé IA" }}
                            </button>
                        </div>
                    </div>

                    // Progress bar during analysis
                    <Show when=move || { analyzing.get() || progress_pct.get() > 0 }>
                        <div class="space-y-1.5 pt-2">
                            <div class="flex items-center justify-between text-xs font-medium text-[var(--muted)]">
                                <span>{move || if analyzing.get() { "Analyse et attribution en cours…" } else { "Analyse terminée" }}</span>
                                <span>{move || progress_text.get()}</span>
                            </div>
                            <div class="h-2.5 w-full overflow-hidden rounded-full bg-[color-mix(in_srgb,var(--fg)_10%,transparent)]">
                                <div
                                    class="h-full rounded-full bg-[var(--brand)] transition-all duration-200"
                                    style=move || format!("width: {}%", progress_pct.get())
                                />
                            </div>
                        </div>
                    </Show>
                </div>

                // Preview table of cleaned bank transactions (inline editable + full-view mode)
                <Show when=move || preview.get().is_some()>
                    {move || {
                        let summary_line = move || {
                            preview.get().map(|p| {
                                let hdr_line = p.header_row_index + 1;
                                format!(
                                    "Feuille « {} » (en-têtes ligne {}) · {} opérations · Total crédits : {:.2} €",
                                    p.selected_sheet, hdr_line, p.transactions.len(), p.total_credit
                                )
                            }).unwrap_or_default()
                        };
                        let filtered_preview = Signal::derive(move || {
                            let q = preview_filter.get().trim().to_lowercase();
                            let kind = preview_amount_kind.get();
                            let f_date = col_date.get().trim().to_lowercase();
                            let f_court = col_court.get().trim().to_lowercase();
                            let f_type = col_type.get().trim().to_lowercase();
                            let f_lib = col_libelle.get().trim().to_lowercase();
                            let f_val = col_valeur.get().trim().to_lowercase();
                            let f_amt = col_montant.get();
                            let Some(p) = preview.get() else {
                                return Vec::new();
                            };
                            p.transactions
                                .into_iter()
                                .enumerate()
                                .filter(|(_, r)| {
                                    if kind == "credit" && r.montant <= 0.0 {
                                        return false;
                                    }
                                    if kind == "debit" && r.montant > 0.0 {
                                        return false;
                                    }
                                    if !q.is_empty() {
                                        let hay = format!(
                                            "{} {} {} {} {} {:.2}",
                                            r.date_operation,
                                            r.libelle_court,
                                            r.type_operation,
                                            r.libelle_operation,
                                            r.valeur,
                                            r.montant
                                        )
                                        .to_lowercase();
                                        if !hay.contains(&q) {
                                            return false;
                                        }
                                    }
                                    if !f_date.is_empty() && !r.date_operation.to_lowercase().contains(&f_date) {
                                        return false;
                                    }
                                    if !f_court.is_empty() && !r.libelle_court.to_lowercase().contains(&f_court) {
                                        return false;
                                    }
                                    if !f_type.is_empty() && !r.type_operation.to_lowercase().contains(&f_type) {
                                        return false;
                                    }
                                    if !f_lib.is_empty() && !r.libelle_operation.to_lowercase().contains(&f_lib) {
                                        return false;
                                    }
                                    if !f_val.is_empty() && !r.valeur.to_lowercase().contains(&f_val) {
                                        return false;
                                    }
                                    if !matches_amount_filter(r.montant, &f_amt) {
                                        return false;
                                    }
                                    true
                                })
                                .collect::<Vec<_>>()
                        });
                        let has_preview_filters = Signal::derive(move || {
                            !preview_filter.get().trim().is_empty()
                                || preview_amount_kind.get() != "all"
                                || !col_date.get().trim().is_empty()
                                || !col_court.get().trim().is_empty()
                                || !col_type.get().trim().is_empty()
                                || !col_libelle.get().trim().is_empty()
                                || !col_valeur.get().trim().is_empty()
                                || !col_montant.get().trim().is_empty()
                        });
                        let preview_total_pages = Signal::derive(move || {
                            let total = filtered_preview.get().len();
                            let sz = preview_page_size.get().max(1);
                            total.div_ceil(sz).max(1)
                        });
                        let col_filter_cls = "w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none";
                        let container_cls = move || {
                            if full_view.get() {
                                "fixed inset-0 z-[150] flex flex-col gap-3 bg-[var(--bg)] p-4"
                            } else {
                                "space-y-3"
                            }
                        };
                        let table_wrap_cls = move || {
                            if full_view.get() {
                                "min-h-0 flex-1 overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
                            } else {
                                "max-h-[480px] overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
                            }
                        };
                        view! {
                            <div class=container_cls>
                                <div class="flex flex-wrap items-center justify-between gap-2">
                                    <div class="flex min-w-0 flex-1 flex-wrap items-center gap-3">
                                        <p class="text-sm text-[var(--muted)]">{summary_line}</p>
                                        <span class="rounded-md bg-[color-mix(in_srgb,var(--brand)_10%,transparent)] px-2 py-0.5 text-[11px] font-medium text-[var(--brand)]">
                                            "Cellules éditables"
                                        </span>
                                    </div>
                                    <div class="flex flex-wrap items-center gap-2">
                                        <input
                                            type="text"
                                            placeholder="Rechercher dans le relevé…"
                                            class="w-56 rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs"
                                            prop:value=move || preview_filter.get()
                                            on:input=move |ev| {
                                                preview_filter.set(event_target_value(&ev));
                                                preview_page.set(1);
                                            }
                                        />
                                        <select
                                            class="rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-2.5 py-1.5 text-xs font-medium"
                                            prop:value=move || preview_amount_kind.get()
                                            on:change=move |ev| {
                                                preview_amount_kind.set(event_target_value(&ev));
                                                preview_page.set(1);
                                            }
                                        >
                                            <option value="all">"Tous les montants"</option>
                                            <option value="credit">"Crédits (> 0 €)"</option>
                                            <option value="debit">"Débits (≤ 0 €)"</option>
                                        </select>
                                        <Show when=move || has_preview_filters.get()>
                                            <button
                                                type="button"
                                                class="rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5 text-xs font-semibold text-[var(--brand-red)] hover:border-[var(--brand-red)]"
                                                on:click=move |_| {
                                                    preview_filter.set(String::new());
                                                    preview_amount_kind.set("all".to_string());
                                                    col_date.set(String::new());
                                                    col_court.set(String::new());
                                                    col_type.set(String::new());
                                                    col_libelle.set(String::new());
                                                    col_valeur.set(String::new());
                                                    col_montant.set(String::new());
                                                    preview_page.set(1);
                                                }
                                            >
                                                "✕ Effacer filtres"
                                            </button>
                                        </Show>
                                        <Button
                                            on_click=Callback::new(move |_| {
                                                if !analyzing.get_untracked() {
                                                    full_view.set(false);
                                                    run_analyze();
                                                }
                                            })
                                        >
                                            {move || if analyzing.get() { "Analyse en cours…" } else { "⚡ Analyser et attribuer" }}
                                        </Button>
                                        <button
                                            type="button"
                                            class=move || {
                                                if full_view.get() {
                                                    "inline-flex h-9 w-9 items-center justify-center rounded-xl bg-[var(--brand-red)] text-lg font-bold text-white shadow hover:brightness-110"
                                                } else {
                                                    "inline-flex h-9 items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-xs font-semibold hover:border-[var(--brand)] hover:text-[var(--brand)]"
                                                }
                                            }
                                            title=move || if full_view.get() { "Quitter le plein écran" } else { "Mode plein écran" }
                                            on:click=move |_| full_view.update(|v| *v = !*v)
                                        >
                                            {move || if full_view.get() { "×" } else { "⤢ Plein écran" }}
                                        </button>
                                    </div>
                                </div>

                                <div class=table_wrap_cls>
                                    <table class="w-full border-collapse text-left text-xs">
                                        <thead class="sticky top-0 z-10 bg-[var(--bg-elevated)] text-[11px] uppercase text-[var(--muted)]">
                                            <tr class="border-b border-[var(--border)]">
                                                <th class="w-10 px-2 py-2 text-center">"#"</th>
                                                <th class="w-28 px-2 py-2">"Date op."</th>
                                                <th class="w-40 px-2 py-2">"Libellé court"</th>
                                                <th class="w-36 px-2 py-2">"Type"</th>
                                                <th class="min-w-[320px] px-2 py-2">"Libellé opération"</th>
                                                <th class="w-28 px-2 py-2">"Valeur"</th>
                                                <th class="w-28 px-2 py-2 text-right">"Montant (€)"</th>
                                                <th class="w-10 px-2 py-2 text-center">""</th>
                                            </tr>
                                            <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--bg-elevated)_85%,var(--surface))]">
                                                <th class="px-1.5 py-1.5"></th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="Filtrer…"
                                                        class=col_filter_cls
                                                        prop:value=move || col_date.get()
                                                        on:input=move |ev| { col_date.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="Filtrer…"
                                                        class=col_filter_cls
                                                        prop:value=move || col_court.get()
                                                        on:input=move |ev| { col_court.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="Filtrer…"
                                                        class=col_filter_cls
                                                        prop:value=move || col_type.get()
                                                        on:input=move |ev| { col_type.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="Filtrer libellé…"
                                                        class=col_filter_cls
                                                        prop:value=move || col_libelle.get()
                                                        on:input=move |ev| { col_libelle.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="Filtrer…"
                                                        class=col_filter_cls
                                                        prop:value=move || col_valeur.get()
                                                        on:input=move |ev| { col_valeur.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        placeholder="ex. >20, 10"
                                                        class=col_filter_cls
                                                        prop:value=move || col_montant.get()
                                                        on:input=move |ev| { col_montant.set(event_target_value(&ev)); preview_page.set(1); }
                                                    />
                                                </th>
                                                <th class="px-1.5 py-1.5"></th>
                                            </tr>
                                        </thead>
                                        <tbody class="divide-y divide-[var(--border)]">
                                            <For
                                                each=move || {
                                                    let rows = filtered_preview.get();
                                                    let sz = preview_page_size.get().max(1);
                                                    let max_p = rows.len().div_ceil(sz).max(1);
                                                    let page = preview_page.get().clamp(1, max_p);
                                                    let start = (page - 1) * sz;
                                                    rows.into_iter().skip(start).take(sz).collect::<Vec<_>>()
                                                }
                                                key=|pair| format!("{}:{}", pair.0, pair.1.row_index)
                                                children=move |pair| {
                                                    let (orig_idx, r) = pair;
                                                    let is_pos = r.montant >= 0.0;
                                                    let amt_input_cls = if is_pos {
                                                        "w-full rounded border border-transparent bg-transparent px-1.5 py-1 text-right font-semibold text-[var(--brand)] hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none"
                                                    } else {
                                                        "w-full rounded border border-transparent bg-transparent px-1.5 py-1 text-right font-semibold text-[var(--brand-red)] hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none"
                                                    };
                                                    let cell_cls = "w-full rounded border border-transparent bg-transparent px-1.5 py-1 hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none";
                                                    view! {
                                                        <tr class="hover:bg-[color-mix(in_srgb,var(--fg)_3%,transparent)]">
                                                            <td class="px-2 py-1 text-center text-[11px] text-[var(--muted)]">{orig_idx + 1}</td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="text"
                                                                    class=cell_cls
                                                                    prop:value=r.date_operation.clone()
                                                                    on:change=move |ev| {
                                                                        let v = event_target_value(&ev);
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                    row.date_operation = v;
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="text"
                                                                    class=cell_cls
                                                                    prop:value=r.libelle_court.clone()
                                                                    on:change=move |ev| {
                                                                        let v = event_target_value(&ev);
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                    row.libelle_court = v;
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="text"
                                                                    class=cell_cls
                                                                    prop:value=r.type_operation.clone()
                                                                    on:change=move |ev| {
                                                                        let v = event_target_value(&ev);
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                    row.type_operation = v;
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="text"
                                                                    class=cell_cls
                                                                    title=r.libelle_operation.clone()
                                                                    prop:value=r.libelle_operation.clone()
                                                                    on:change=move |ev| {
                                                                        let v = event_target_value(&ev);
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                    row.libelle_operation = v;
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="text"
                                                                    class=cell_cls
                                                                    prop:value=r.valeur.clone()
                                                                    on:change=move |ev| {
                                                                        let v = event_target_value(&ev);
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                    row.valeur = v;
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1">
                                                                <input
                                                                    type="number"
                                                                    step="0.01"
                                                                    class=amt_input_cls
                                                                    prop:value=format!("{:.2}", r.montant)
                                                                    on:change=move |ev| {
                                                                        let raw = event_target_value(&ev).replace(',', ".");
                                                                        if let Ok(val) = raw.parse::<f64>() {
                                                                            preview.update(|opt| {
                                                                                if let Some(p) = opt {
                                                                                    if let Some(row) = p.transactions.get_mut(orig_idx) {
                                                                                        row.montant = val;
                                                                                    }
                                                                                    p.total_credit = p.transactions.iter().filter(|x| x.montant > 0.0).map(|x| x.montant).sum();
                                                                                }
                                                                            });
                                                                        }
                                                                    }
                                                                />
                                                            </td>
                                                            <td class="px-1 py-1 text-center">
                                                                <button
                                                                    type="button"
                                                                    class="rounded px-1.5 py-0.5 text-xs text-[var(--muted)] hover:bg-[color-mix(in_srgb,var(--brand-red)_12%,transparent)] hover:text-[var(--brand-red)]"
                                                                    title="Supprimer cette ligne"
                                                                    on:click=move |_| {
                                                                        preview.update(|opt| {
                                                                            if let Some(p) = opt {
                                                                                if orig_idx < p.transactions.len() {
                                                                                    p.transactions.remove(orig_idx);
                                                                                    p.total_rows = p.transactions.len();
                                                                                    p.total_credit = p.transactions.iter().filter(|x| x.montant > 0.0).map(|x| x.montant).sum();
                                                                                }
                                                                            }
                                                                        });
                                                                    }
                                                                >
                                                                    "×"
                                                                </button>
                                                            </td>
                                                        </tr>
                                                    }
                                                }
                                            />
                                        </tbody>
                                    </table>
                                </div>

                                // Pagination bar for Step 1 preview
                                <div class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-xs">
                                    <div class="flex items-center gap-2 text-[var(--muted)]">
                                        <span>
                                            {move || {
                                                let total = filtered_preview.get().len();
                                                if total == 0 {
                                                    "0 opération".to_string()
                                                } else {
                                                    let sz = preview_page_size.get().max(1);
                                                    let max_p = total.div_ceil(sz).max(1);
                                                    let page = preview_page.get().clamp(1, max_p);
                                                    let from = (page - 1) * sz + 1;
                                                    let to = (page * sz).min(total);
                                                    format!("{from}–{to} sur {total} opérations")
                                                }
                                            }}
                                        </span>
                                        <select
                                            class="rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-2 py-1 text-xs"
                                            prop:value=move || preview_page_size.get().to_string()
                                            on:change=move |ev| {
                                                if let Ok(sz) = event_target_value(&ev).parse::<usize>() {
                                                    preview_page_size.set(sz);
                                                    preview_page.set(1);
                                                }
                                            }
                                        >
                                            <option value="25">"25 / page"</option>
                                            <option value="50">"50 / page"</option>
                                            <option value="100">"100 / page"</option>
                                            <option value="250">"250 / page"</option>
                                        </select>
                                    </div>
                                    <div class="flex items-center gap-1">
                                        <button
                                            type="button"
                                            class="rounded-lg border border-[var(--border)] px-2 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                            disabled=move || { preview_page.get() <= 1 }
                                            on:click=move |_| preview_page.set(1)
                                        >
                                            "«"
                                        </button>
                                        <button
                                            type="button"
                                            class="rounded-lg border border-[var(--border)] px-2.5 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                            disabled=move || { preview_page.get() <= 1 }
                                            on:click=move |_| preview_page.update(|p| *p = p.saturating_sub(1).max(1))
                                        >
                                            "‹ Préc."
                                        </button>
                                        <span class="px-2 font-medium text-[var(--fg)]">
                                            {move || format!("Page {} / {}", preview_page.get().min(preview_total_pages.get()), preview_total_pages.get())}
                                        </span>
                                        <button
                                            type="button"
                                            class="rounded-lg border border-[var(--border)] px-2.5 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                            disabled=move || { preview_page.get() >= preview_total_pages.get() }
                                            on:click=move |_| preview_page.update(|p| *p = (*p + 1).min(preview_total_pages.get_untracked()))
                                        >
                                            "Suiv. ›"
                                        </button>
                                        <button
                                            type="button"
                                            class="rounded-lg border border-[var(--border)] px-2 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                            disabled=move || { preview_page.get() >= preview_total_pages.get() }
                                            on:click=move |_| preview_page.set(preview_total_pages.get_untracked())
                                        >
                                            "»"
                                        </button>
                                    </div>
                                </div>
                            </div>
                        }
                    }}
                </Show>
            </Show>

            // ── STEP 2: 4-TAB REVIEW & EDITING ──────────────────────────────────
            <Show when=move || step.get() == "review">
                <div class="grid gap-3 sm:grid-cols-4">
                    <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3">
                        <p class="text-xs text-[var(--muted)]">"Trouvés (prêts à appliquer)"</p>
                        <p class="mt-1 font-display text-2xl font-bold text-[var(--brand)]">{move || found_count.get()}</p>
                        <p class="text-xs text-[var(--muted)]">{move || format!("{:.2} €", found_total_eur.get())}</p>
                    </div>
                    <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3">
                        <p class="text-xs text-[var(--muted)]">"À vérifier"</p>
                        <p class="mt-1 font-display text-2xl font-bold text-amber-600">{move || to_check_count.get()}</p>
                    </div>
                    <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3">
                        <p class="text-xs text-[var(--muted)]">"Non trouvés"</p>
                        <p class="mt-1 font-display text-2xl font-bold text-[var(--brand-red)]">{move || not_found_count.get()}</p>
                    </div>
                    <div class="rounded-2xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3">
                        <p class="text-xs text-[var(--muted)]">"Ignorés (frais/débits)"</p>
                        <p class="mt-1 font-display text-2xl font-bold text-[var(--muted)]">{move || ignored_count.get()}</p>
                    </div>
                </div>

                <div class=move || {
                    if full_view.get() {
                        "fixed inset-0 z-[150] flex flex-col gap-3 bg-[var(--bg)] p-4"
                    } else {
                        "space-y-3"
                    }
                }>
                    <div class="flex flex-wrap items-center justify-between gap-3">
                        <Tabs items=tab_items active=active_tab />
                        <div class="flex flex-wrap items-center gap-2">
                            <div class="w-64 max-w-full">
                                <Input
                                    placeholder="Filtrer par nom, carte, libellé…"
                                    value=filter_q.into()
                                    on_input=Callback::new(move |v| {
                                        filter_q.set(v);
                                        rev_page.set(1);
                                    })
                                />
                            </div>
                            <Show when=move || {
                                !filter_q.get().trim().is_empty()
                                    || !rev_col_date.get().trim().is_empty()
                                    || !rev_col_member.get().trim().is_empty()
                                    || !rev_col_period.get().is_empty()
                                    || !rev_col_amount.get().trim().is_empty()
                                    || !rev_col_libelle.get().trim().is_empty()
                                    || !rev_col_details.get().trim().is_empty()
                            }>
                                <button
                                    type="button"
                                    class="rounded-xl border border-[var(--border)] bg-[var(--surface)] px-2.5 py-2 text-xs font-semibold text-[var(--brand-red)] hover:border-[var(--brand-red)]"
                                    on:click=move |_| {
                                        filter_q.set(String::new());
                                        rev_col_date.set(String::new());
                                        rev_col_member.set(String::new());
                                        rev_col_period.set(String::new());
                                        rev_col_amount.set(String::new());
                                        rev_col_libelle.set(String::new());
                                        rev_col_details.set(String::new());
                                        rev_page.set(1);
                                    }
                                >
                                    "✕ Effacer filtres"
                                </button>
                            </Show>
                            <button
                                type="button"
                                class=move || {
                                    if full_view.get() {
                                        "inline-flex h-9 w-9 items-center justify-center rounded-xl bg-[var(--brand-red)] text-lg font-bold text-white shadow hover:brightness-110"
                                    } else {
                                        "inline-flex h-9 items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 text-xs font-semibold hover:border-[var(--brand)] hover:text-[var(--brand)]"
                                    }
                                }
                                title=move || if full_view.get() { "Quitter le plein écran" } else { "Mode plein écran" }
                                on:click=move |_| full_view.update(|v| *v = !*v)
                            >
                                {move || if full_view.get() { "×" } else { "⤢ Plein écran" }}
                            </button>
                        </div>
                    </div>

                    <div class=move || {
                        if full_view.get() {
                            "min-h-0 flex-1 overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
                        } else {
                            "max-h-[540px] overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
                        }
                    }>
                        <table class="w-full border-collapse text-left text-xs">
                            <thead class="sticky top-0 z-10 bg-[var(--bg-elevated)] text-[11px] uppercase text-[var(--muted)]">
                                <tr class="border-b border-[var(--border)]">
                                    <th class="w-28 px-2 py-2">"Date"</th>
                                    <th class="px-2 py-2">"Adhérent attribué"</th>
                                    <th class="px-2 py-2">"Session"</th>
                                    <th class="w-28 px-2 py-2 text-right">"Montant (€)"</th>
                                    <th class="min-w-[260px] px-2 py-2">"Libellé opération"</th>
                                    <th class="px-2 py-2">"Détails"</th>
                                    <th class="px-2 py-2 text-right">"Actions"</th>
                                </tr>
                                <tr class="border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--bg-elevated)_85%,var(--surface))]">
                                    <th class="px-1.5 py-1.5">
                                        <input
                                            type="text"
                                            placeholder="Filtrer…"
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_date.get()
                                            on:input=move |ev| { rev_col_date.set(event_target_value(&ev)); rev_page.set(1); }
                                        />
                                    </th>
                                    <th class="px-1.5 py-1.5">
                                        <input
                                            type="text"
                                            placeholder="Carte ou nom…"
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_member.get()
                                            on:input=move |ev| { rev_col_member.set(event_target_value(&ev)); rev_page.set(1); }
                                        />
                                    </th>
                                    <th class="px-1.5 py-1.5">
                                        <select
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_period.get()
                                            on:change=move |ev| { rev_col_period.set(event_target_value(&ev)); rev_page.set(1); }
                                        >
                                            <option value="">"Toutes"</option>
                                            {move || {
                                                periods
                                                    .get()
                                                    .into_iter()
                                                    .map(|p| view! { <option value=p.id>{p.label}</option> })
                                                    .collect_view()
                                            }}
                                        </select>
                                    </th>
                                    <th class="px-1.5 py-1.5">
                                        <input
                                            type="text"
                                            placeholder="ex. >20"
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_amount.get()
                                            on:input=move |ev| { rev_col_amount.set(event_target_value(&ev)); rev_page.set(1); }
                                        />
                                    </th>
                                    <th class="px-1.5 py-1.5">
                                        <input
                                            type="text"
                                            placeholder="Filtrer libellé…"
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_libelle.get()
                                            on:input=move |ev| { rev_col_libelle.set(event_target_value(&ev)); rev_page.set(1); }
                                        />
                                    </th>
                                    <th class="px-1.5 py-1.5">
                                        <input
                                            type="text"
                                            placeholder="Filtrer détails…"
                                            class="w-full rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 py-1 text-[11px] font-normal normal-case text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none"
                                            prop:value=move || rev_col_details.get()
                                            on:input=move |ev| { rev_col_details.set(event_target_value(&ev)); rev_page.set(1); }
                                        />
                                    </th>
                                    <th class="px-1.5 py-1.5"></th>
                                </tr>
                            </thead>
                            <tbody class="divide-y divide-[var(--border)]">
                                <For
                                    each=move || {
                                        let rows = visible_items.get();
                                        let sz = rev_page_size.get().max(1);
                                        let max_p = rows.len().div_ceil(sz).max(1);
                                        let page = rev_page.get().clamp(1, max_p);
                                        let start = (page - 1) * sz;
                                        rows.into_iter().skip(start).take(sz).collect::<Vec<_>>()
                                    }
                                    key=|pair| format!("{}:{}:{:?}:{:?}", pair.0, pair.1.bucket, pair.1.member_id, pair.1.target_period_id)
                                    children=move |pair| {
                                        let (orig_idx, it) = pair;
                                        let cur_mid = it.member_id.clone().unwrap_or_default();
                                        let cur_pid = it.target_period_id.clone().unwrap_or_default();
                                        let is_found = it.bucket == "found";
                                        let is_ignored = it.bucket == "ignored";
                                        let amt_cls = if it.montant >= 0.0 {
                                            "w-full rounded border border-transparent bg-transparent px-1.5 py-1 text-right font-semibold text-[var(--brand)] hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none"
                                        } else {
                                            "w-full rounded border border-transparent bg-transparent px-1.5 py-1 text-right font-semibold text-[var(--brand-red)] hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none"
                                        };
                                        let cell_cls = "w-full rounded border border-transparent bg-transparent px-1.5 py-1 hover:border-[var(--border)] focus:border-[var(--brand)] focus:bg-[var(--bg-elevated)] focus:outline-none";
                                        view! {
                                            <tr class="hover:bg-[color-mix(in_srgb,var(--fg)_3%,transparent)]">
                                                <td class="px-1.5 py-1.5 font-medium">
                                                    <input
                                                        type="text"
                                                        class=cell_cls
                                                        prop:value=it.date_operation.clone()
                                                        on:change=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            items.update(|list| {
                                                                if let Some(row) = list.get_mut(orig_idx) {
                                                                    row.date_operation = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </td>
                                                <td class="min-w-[210px] px-2 py-1.5">
                                                    <select
                                                        class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-2 py-1 text-xs"
                                                        prop:value=cur_mid
                                                        on:change=move |ev| {
                                                            let new_mid = event_target_value(&ev);
                                                            let m_opt = members.get_untracked().into_iter().find(|m| m.id == new_mid);
                                                            items.update(|list| {
                                                                if let Some(row) = list.get_mut(orig_idx) {
                                                                    if let Some(m) = m_opt {
                                                                        row.member_id = Some(m.id);
                                                                        row.card_number = Some(m.card_number);
                                                                        row.member_name = Some(format!("{} {}", m.last_name, m.first_name));
                                                                        row.method = "manual".into();
                                                                    } else {
                                                                        row.member_id = None;
                                                                        row.card_number = None;
                                                                        row.member_name = None;
                                                                    }
                                                                }
                                                            });
                                                        }
                                                    >
                                                        <option value="">"— Non attribué —"</option>
                                                        {move || {
                                                            members
                                                                .get()
                                                                .into_iter()
                                                                .map(|m| {
                                                                    let lbl = format!("{} — {} {}", m.card_number, m.last_name, m.first_name);
                                                                    view! { <option value=m.id>{lbl}</option> }
                                                                })
                                                                .collect_view()
                                                        }}
                                                    </select>
                                                </td>
                                                <td class="min-w-[110px] px-2 py-1.5">
                                                    <select
                                                        class="w-full rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-2 py-1 text-xs"
                                                        prop:value=cur_pid
                                                        on:change=move |ev| {
                                                            let new_pid = event_target_value(&ev);
                                                            let p_opt = periods.get_untracked().into_iter().find(|p| p.id == new_pid);
                                                            items.update(|list| {
                                                                if let Some(row) = list.get_mut(orig_idx) {
                                                                    if let Some(p) = p_opt {
                                                                        row.target_period_id = Some(p.id);
                                                                        row.target_period_month = Some(p.period_month);
                                                                        row.target_period_label = Some(p.label);
                                                                    }
                                                                }
                                                            });
                                                        }
                                                    >
                                                        {move || {
                                                            periods
                                                                .get()
                                                                .into_iter()
                                                                .map(|p| view! { <option value=p.id>{p.label}</option> })
                                                                .collect_view()
                                                        }}
                                                    </select>
                                                </td>
                                                <td class="px-1.5 py-1.5">
                                                    <input
                                                        type="number"
                                                        step="0.01"
                                                        class=amt_cls
                                                        prop:value=format!("{:.2}", it.montant)
                                                        on:change=move |ev| {
                                                            let raw = event_target_value(&ev).replace(',', ".");
                                                            if let Ok(val) = raw.parse::<f64>() {
                                                                items.update(|list| {
                                                                    if let Some(row) = list.get_mut(orig_idx) {
                                                                        row.montant = val;
                                                                    }
                                                                });
                                                            }
                                                        }
                                                    />
                                                </td>
                                                <td class="px-1.5 py-1.5">
                                                    <input
                                                        type="text"
                                                        class=cell_cls
                                                        title=it.libelle_operation.clone()
                                                        prop:value=it.libelle_operation.clone()
                                                        on:change=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            items.update(|list| {
                                                                if let Some(row) = list.get_mut(orig_idx) {
                                                                    row.libelle_operation = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </td>
                                                <td class="min-w-[160px] px-1.5 py-1.5 text-[var(--muted)]">
                                                    <input
                                                        type="text"
                                                        class=cell_cls
                                                        title=it.details.clone()
                                                        prop:value=it.details.clone()
                                                        on:change=move |ev| {
                                                            let v = event_target_value(&ev);
                                                            items.update(|list| {
                                                                if let Some(row) = list.get_mut(orig_idx) {
                                                                    row.details = v;
                                                                }
                                                            });
                                                        }
                                                    />
                                                </td>
                                                <td class="whitespace-nowrap px-2 py-1.5 text-right">
                                                    <div class="inline-flex gap-1">
                                                        {(!is_found).then(|| view! {
                                                            <button
                                                                type="button"
                                                                class="rounded-lg bg-[var(--brand)] px-2.5 py-1 text-[11px] font-semibold text-white hover:brightness-110"
                                                                title="Accepter et déplacer dans Trouvés"
                                                                on:click=move |_| {
                                                                    let mut missing_member = false;
                                                                    items.update(|list| {
                                                                        if let Some(row) = list.get_mut(orig_idx) {
                                                                            if row.member_id.is_some() {
                                                                                row.bucket = "found".into();
                                                                                row.status_label = "Accepté".into();
                                                                                row.method = "manual".into();
                                                                            } else {
                                                                                missing_member = true;
                                                                            }
                                                                        }
                                                                    });
                                                                    if missing_member {
                                                                        error.set(Some("Sélectionnez d'abord un adhérent avant d'accepter cette ligne.".into()));
                                                                    } else {
                                                                        error.set(None);
                                                                    }
                                                                }
                                                            >
                                                                "✓ Accepter"
                                                            </button>
                                                        })}
                                                        {(!is_ignored).then(|| view! {
                                                            <button
                                                                type="button"
                                                                class="rounded-lg border border-[var(--border)] px-2 py-1 text-[11px] font-semibold text-[var(--muted)] hover:text-[var(--fg)]"
                                                                on:click=move |_| {
                                                                    items.update(|list| {
                                                                        if let Some(row) = list.get_mut(orig_idx) {
                                                                            row.bucket = "ignored".into();
                                                                        }
                                                                    });
                                                                }
                                                            >
                                                                "Ignorer"
                                                            </button>
                                                        })}
                                                    </div>
                                                </td>
                                            </tr>
                                        }
                                    }
                                />
                            </tbody>
                        </table>
                    </div>

                    // Pagination bar for Step 2 review
                    <div class="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-xs">
                        <div class="flex items-center gap-2 text-[var(--muted)]">
                            <span>
                                {move || {
                                    let total = visible_items.get().len();
                                    if total == 0 {
                                        "0 opération".to_string()
                                    } else {
                                        let sz = rev_page_size.get().max(1);
                                        let max_p = total.div_ceil(sz).max(1);
                                        let page = rev_page.get().clamp(1, max_p);
                                        let from = (page - 1) * sz + 1;
                                        let to = (page * sz).min(total);
                                        format!("{from}–{to} sur {total} opérations")
                                    }
                                }}
                            </span>
                            <select
                                class="rounded-lg border border-[var(--border)] bg-[var(--bg-elevated)] px-2 py-1 text-xs"
                                prop:value=move || rev_page_size.get().to_string()
                                on:change=move |ev| {
                                    if let Ok(sz) = event_target_value(&ev).parse::<usize>() {
                                        rev_page_size.set(sz);
                                        rev_page.set(1);
                                    }
                                }
                            >
                                <option value="25">"25 / page"</option>
                                <option value="50">"50 / page"</option>
                                <option value="100">"100 / page"</option>
                                <option value="250">"250 / page"</option>
                            </select>
                        </div>
                        <div class="flex items-center gap-1">
                            <button
                                type="button"
                                class="rounded-lg border border-[var(--border)] px-2 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                disabled=move || { rev_page.get() <= 1 }
                                on:click=move |_| rev_page.set(1)
                            >
                                "«"
                            </button>
                            <button
                                type="button"
                                class="rounded-lg border border-[var(--border)] px-2.5 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                disabled=move || { rev_page.get() <= 1 }
                                on:click=move |_| rev_page.update(|p| *p = p.saturating_sub(1).max(1))
                            >
                                "‹ Préc."
                            </button>
                            <span class="px-2 font-medium text-[var(--fg)]">
                                {move || {
                                    let max_p = visible_items.get().len().div_ceil(rev_page_size.get().max(1)).max(1);
                                    format!("Page {} / {}", rev_page.get().min(max_p), max_p)
                                }}
                            </span>
                            <button
                                type="button"
                                class="rounded-lg border border-[var(--border)] px-2.5 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                disabled=move || {
                                    let max_p = visible_items.get().len().div_ceil(rev_page_size.get().max(1)).max(1);
                                    rev_page.get() >= max_p
                                }
                                on:click=move |_| {
                                    let max_p = visible_items.get_untracked().len().div_ceil(rev_page_size.get_untracked().max(1)).max(1);
                                    rev_page.update(|p| *p = (*p + 1).min(max_p));
                                }
                            >
                                "Suiv. ›"
                            </button>
                            <button
                                type="button"
                                class="rounded-lg border border-[var(--border)] px-2 py-1 font-semibold hover:border-[var(--brand)] disabled:opacity-40"
                                disabled=move || {
                                    let max_p = visible_items.get().len().div_ceil(rev_page_size.get().max(1)).max(1);
                                    rev_page.get() >= max_p
                                }
                                on:click=move |_| {
                                    let max_p = visible_items.get_untracked().len().div_ceil(rev_page_size.get_untracked().max(1)).max(1);
                                    rev_page.set(max_p);
                                }
                            >
                                "»"
                            </button>
                        </div>
                    </div>
                </div>
            </Show>

            // Apply Confirmation Modal
            <Modal
                open=apply_confirm_open.into()
                on_close=Callback::new(move |_| apply_confirm_open.set(false))
                title="Appliquer les transactions aux cotisations ?"
            >
                <div class="space-y-4">
                    <p class="text-sm text-[var(--muted)]">
                        {move || format!(
                            "Vous allez appliquer {} transactions validées (total {:.2} €) dans la grille de cotisations {}. Les montants remplaceront les valeurs existantes sur la session correspondante (sans cumul en cas de ré-import) et seront synchronisés directement sur Firebase Firestore.",
                            found_count.get(),
                            found_total_eur.get(),
                            target_year.get()
                        )}
                    </p>
                    <div class="flex justify-end gap-2">
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| apply_confirm_open.set(false))
                        >
                            "Annuler"
                        </Button>
                        <Button on_click=Callback::new(move |_| confirm_apply())>
                            "Confirmer et appliquer"
                        </Button>
                    </div>
                </div>
            </Modal>
        </div>
    }
}

fn matches_amount_filter(amount: f64, raw: &str) -> bool {
    let q = raw.trim().replace(',', ".");
    if q.is_empty() {
        return true;
    }
    if let Some(rest) = q.strip_prefix(">=") {
        if let Ok(v) = rest.trim().parse::<f64>() {
            return amount >= v;
        }
    } else if let Some(rest) = q.strip_prefix("<=") {
        if let Ok(v) = rest.trim().parse::<f64>() {
            return amount <= v;
        }
    } else if let Some(rest) = q.strip_prefix('>') {
        if let Ok(v) = rest.trim().parse::<f64>() {
            return amount > v;
        }
    } else if let Some(rest) = q.strip_prefix('<') {
        if let Ok(v) = rest.trim().parse::<f64>() {
            return amount < v;
        }
    }
    format!("{amount:.2}").contains(&q)
}
