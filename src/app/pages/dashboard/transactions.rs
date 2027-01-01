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

    let file_path = RwSignal::new(String::new());
    let selected_sheet = RwSignal::new(String::new());
    let target_year = RwSignal::new(chrono::Local::now().year());
    let preview = RwSignal::new(Option::<BankStatementPreview>::None);

    let members = RwSignal::new(Vec::<Member>::new());
    let periods = RwSignal::new(Vec::<PlanningPeriod>::new());
    let ai_info = RwSignal::new(Option::<AiDecisionConfigInfo>::None);
    let use_ai = RwSignal::new(true);

    let busy = RwSignal::new(false);
    let analyzing = RwSignal::new(false);
    let progress_pct = RwSignal::new(0u32);
    let progress_text = RwSignal::new(String::new());
    let error = RwSignal::new(Option::<String>::None);
    let info = RwSignal::new(Option::<String>::None);

    // Review state
    let items = RwSignal::new(Vec::<MatchedTransaction>::new());
    let active_tab = RwSignal::new("found");
    let filter_q = RwSignal::new(String::new());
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
                        "{} {} {} {} {}",
                        it.card_number.as_deref().unwrap_or(""),
                        it.member_name.as_deref().unwrap_or(""),
                        it.extracted_sender,
                        it.libelle_operation,
                        it.date_operation
                    )
                    .to_lowercase();
                    if !hay.contains(&q) {
                        return false;
                    }
                }
                true
            })
            .collect::<Vec<_>>()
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
        error.set(None);
        info.set(None);
        spawn_local(async move {
            match api::apply_bank_transactions(y, &payload).await {
                Ok(res) => {
                    info.set(Some(format!(
                        "✓ {} opérations ({:.2} €) appliquées sur {} périodes de cotisation {}.",
                        res.applied_transactions, res.total_amount, res.updated_cells, y
                    )));
                }
                Err(e) => error.set(Some(e)),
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
                <div class="rounded-xl bg-[color-mix(in_srgb,var(--brand)_14%,transparent)] px-4 py-3 text-sm font-medium text-[var(--brand)]">
                    {move || info.get().unwrap_or_default()}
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

                        <label class="flex cursor-pointer items-center gap-2 pb-2 text-sm font-medium">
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
                            <span>
                                {move || {
                                    match ai_info.get() {
                                        Some(cfg) if cfg.has_key => format!("Arbitrage IA activé ({})", cfg.provider),
                                        Some(cfg) => format!("Arbitrage IA ({}, clé non définie — mode règles)", cfg.provider),
                                        None => "Arbitrage IA (optionnel)".into(),
                                    }
                                }}
                            </span>
                        </label>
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

                // Preview table of cleaned bank transactions
                <Show when=move || preview.get().is_some()>
                    {move || {
                        let p = preview.get().unwrap();
                        let preview_rows: Vec<_> = p.transactions.iter().take(100).cloned().collect();
                        let total_rows = p.total_rows;
                        let total_credit = p.total_credit;
                        let hdr_line = p.header_row_index + 1;
                        view! {
                            <div class="space-y-3">
                                <div class="flex flex-wrap items-center justify-between gap-3">
                                    <p class="text-sm text-[var(--muted)]">
                                        {format!(
                                            "Feuille « {} » (en-têtes ligne {}) · {} opérations · Total crédits : {:.2} €",
                                            p.selected_sheet, hdr_line, total_rows, total_credit
                                        )}
                                    </p>
                                    <Button
                                        on_click=Callback::new(move |_| {
                                            if !analyzing.get_untracked() {
                                                run_analyze();
                                            }
                                        })
                                    >
                                        {move || if analyzing.get() { "Analyse en cours…" } else { "⚡ Analyser et attribuer" }}
                                    </Button>
                                </div>

                                <div class="max-h-[460px] overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm">
                                    <table class="w-full border-collapse text-left text-xs">
                                        <thead class="sticky top-0 z-10 bg-[var(--bg-elevated)] text-[11px] uppercase text-[var(--muted)]">
                                            <tr class="border-b border-[var(--border)]">
                                                <th class="px-3 py-2.5">"Date op."</th>
                                                <th class="px-3 py-2.5">"Libellé court"</th>
                                                <th class="px-3 py-2.5">"Type"</th>
                                                <th class="px-3 py-2.5">"Libellé opération"</th>
                                                <th class="px-3 py-2.5">"Valeur"</th>
                                                <th class="px-3 py-2.5 text-right">"Montant"</th>
                                            </tr>
                                        </thead>
                                        <tbody class="divide-y divide-[var(--border)]">
                                            {preview_rows.into_iter().map(|r| {
                                                let amt_cls = if r.montant >= 0.0 {
                                                    "px-3 py-2 text-right font-semibold text-[var(--brand)]"
                                                } else {
                                                    "px-3 py-2 text-right font-semibold text-[var(--brand-red)]"
                                                };
                                                let lib_title = r.libelle_operation.clone();
                                                view! {
                                                    <tr class="hover:bg-[color-mix(in_srgb,var(--fg)_3%,transparent)]">
                                                        <td class="whitespace-nowrap px-3 py-2">{r.date_operation}</td>
                                                        <td class="whitespace-nowrap px-3 py-2">{r.libelle_court}</td>
                                                        <td class="whitespace-nowrap px-3 py-2">{r.type_operation}</td>
                                                        <td class="max-w-md truncate px-3 py-2" title=lib_title>{r.libelle_operation}</td>
                                                        <td class="whitespace-nowrap px-3 py-2">{r.valeur}</td>
                                                        <td class=amt_cls>{format!("{:.2} €", r.montant)}</td>
                                                    </tr>
                                                }
                                            }).collect_view()}
                                        </tbody>
                                    </table>
                                </div>
                                <Show when=move || { total_rows > 100 }>
                                    <p class="text-xs text-[var(--muted)]">
                                        {format!("Aperçu des 100 premières opérations sur {total_rows}. Toutes les {total_rows} opérations seront analysées.")}
                                    </p>
                                </Show>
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

                <div class="flex flex-wrap items-center justify-between gap-3">
                    <Tabs items=tab_items active=active_tab />
                    <div class="w-64 max-w-full">
                        <Input
                            placeholder="Filtrer par nom, carte, libellé…"
                            value=filter_q.into()
                            on_input=Callback::new(move |v| filter_q.set(v))
                        />
                    </div>
                </div>

                <div class="max-h-[540px] overflow-auto rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm">
                    <table class="w-full border-collapse text-left text-xs">
                        <thead class="sticky top-0 z-10 bg-[var(--bg-elevated)] text-[11px] uppercase text-[var(--muted)]">
                            <tr class="border-b border-[var(--border)]">
                                <th class="px-3 py-2.5">"Date"</th>
                                <th class="px-3 py-2.5">"Adhérent attribué"</th>
                                <th class="px-3 py-2.5">"Session"</th>
                                <th class="px-3 py-2.5 text-right">"Montant"</th>
                                <th class="px-3 py-2.5">"Libellé opération"</th>
                                <th class="px-3 py-2.5">"Détails"</th>
                                <th class="px-3 py-2.5 text-right">"Actions"</th>
                            </tr>
                        </thead>
                        <tbody class="divide-y divide-[var(--border)]">
                            <For
                                each=move || { visible_items.get().into_iter().take(250).collect::<Vec<_>>() }
                                key=|pair| format!("{}:{}:{:?}:{:?}", pair.0, pair.1.bucket, pair.1.member_id, pair.1.target_period_id)
                                children=move |pair| {
                                    let (orig_idx, it) = pair;
                                    let cur_mid = it.member_id.clone().unwrap_or_default();
                                    let cur_pid = it.target_period_id.clone().unwrap_or_default();
                                    let is_ignored = it.bucket == "ignored";
                                    let is_to_check = it.bucket == "to_check";
                                    view! {
                                        <tr class="hover:bg-[color-mix(in_srgb,var(--fg)_3%,transparent)]">
                                            <td class="whitespace-nowrap px-3 py-2 font-medium">{it.date_operation.clone()}</td>
                                            <td class="min-w-[210px] px-3 py-2">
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
                                                                    row.bucket = "found".into();
                                                                    row.status_label = "Validé manuellement".into();
                                                                    row.method = "manual".into();
                                                                } else {
                                                                    row.member_id = None;
                                                                    row.card_number = None;
                                                                    row.member_name = None;
                                                                    row.bucket = "not_found".into();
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
                                            <td class="min-w-[110px] px-3 py-2">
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
                                            <td class="whitespace-nowrap px-3 py-2 text-right font-semibold text-[var(--brand)]">
                                                {format!("{:.2} €", it.montant)}
                                            </td>
                                            <td class="max-w-xs truncate px-3 py-2" title=it.libelle_operation.clone()>
                                                {it.libelle_operation.clone()}
                                            </td>
                                            <td class="max-w-[200px] truncate px-3 py-2 text-[var(--muted)]" title=it.details.clone()>
                                                {it.details.clone()}
                                            </td>
                                            <td class="whitespace-nowrap px-3 py-2 text-right">
                                                <div class="inline-flex gap-1">
                                                    {is_to_check.then(|| view! {
                                                        <button
                                                            type="button"
                                                            class="rounded-lg bg-[var(--brand)] px-2 py-1 text-[11px] font-semibold text-white hover:brightness-110"
                                                            on:click=move |_| {
                                                                items.update(|list| {
                                                                    if let Some(row) = list.get_mut(orig_idx) {
                                                                        if row.member_id.is_some() {
                                                                            row.bucket = "found".into();
                                                                            row.status_label = "Validé".into();
                                                                        }
                                                                    }
                                                                });
                                                            }
                                                        >
                                                            "✓ Valider"
                                                        </button>
                                                    })}
                                                    {if !is_ignored {
                                                        view! {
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
                                                        }.into_any()
                                                    } else {
                                                        view! {
                                                            <button
                                                                type="button"
                                                                class="rounded-lg border border-[var(--border)] px-2 py-1 text-[11px] font-semibold text-[var(--brand)]"
                                                                on:click=move |_| {
                                                                    items.update(|list| {
                                                                        if let Some(row) = list.get_mut(orig_idx) {
                                                                            row.bucket = if row.member_id.is_some() { "to_check".into() } else { "not_found".into() };
                                                                        }
                                                                    });
                                                                }
                                                            >
                                                                "Restaurer"
                                                            </button>
                                                        }.into_any()
                                                    }}
                                                </div>
                                            </td>
                                        </tr>
                                    }
                                }
                            />
                        </tbody>
                    </table>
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
                            "Vous allez appliquer {} transactions validées (total {:.2} €) dans la grille de cotisations {}. Les montants seront cumulés sur la session correspondante (mois précédent si hors session) et les soldes seront recalculés automatiquement.",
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
