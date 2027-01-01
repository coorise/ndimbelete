//! Règlements & Conditions d'utilisation — Word/Docs-style rich text editor (staff)
//! and document library + PDF download (members & staff).

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;

use crate::app::components::ui::{Button, ButtonVariant, Input, Modal};
use crate::app::hooks::use_auth;
use crate::app::lib::api;
use crate::app::lib::types::{Regulation, SaveRegulationInput};

fn exec_editor_cmd(cmd: &str, value: Option<&str>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Ok(fn_val) = js_sys::Reflect::get(&doc, &JsValue::from_str("execCommand")) else {
        return;
    };
    let Ok(func) = fn_val.dyn_into::<js_sys::Function>() else {
        return;
    };
    let arg_val = match value {
        Some(v) => JsValue::from_str(v),
        None => JsValue::NULL,
    };
    let _ = func.call3(&doc, &JsValue::from_str(cmd), &JsValue::FALSE, &arg_val);
}

#[component]
pub fn RegulationsPage() -> impl IntoView {
    let auth = use_auth();
    let can_write = Signal::derive(move || {
        auth.is_founder().get() || auth.can_any(&["regulations:write", "*"]).get()
    });

    let items = RwSignal::new(Vec::<Regulation>::new());
    let loading = RwSignal::new(true);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(Option::<String>::None);
    let info = RwSignal::new(Option::<String>::None);

    let search = RwSignal::new(String::new());
    let category_filter = RwSignal::new(String::new());

    // View mode: "list" | "read" | "edit"
    let mode = RwSignal::new("list".to_string());
    let active_doc = RwSignal::new(Option::<Regulation>::None);

    // Editor form state
    let editing_id = RwSignal::new(Option::<String>::None);
    let form_title = RwSignal::new(String::new());
    let form_category = RwSignal::new("Règlement intérieur".to_string());
    let form_version = RwSignal::new("1.0".to_string());
    let form_published = RwSignal::new(true);
    let form_html = RwSignal::new(String::new());
    let editor_ref = NodeRef::<leptos::html::Div>::new();
    let ctx_menu = RwSignal::new(Option::<(i32, i32)>::None);
    let text_color = RwSignal::new("#111827".to_string());
    let bg_color = RwSignal::new("#fef08a".to_string());

    let delete_target = RwSignal::new(Option::<Regulation>::None);

    let reload = move || {
        loading.set(true);
        spawn_local(async move {
            match api::list_regulations().await {
                Ok(list) => items.set(list),
                Err(e) => error.set(Some(e)),
            }
            loading.set(false);
        });
    };

    Effect::new(move |_| {
        reload();
    });

    // Populate contenteditable DOM when entering edit mode
    Effect::new(move |_| {
        if mode.get() == "edit" {
            let html = form_html.get_untracked();
            if let Some(el) = editor_ref.get() {
                el.set_inner_html(&html);
            }
        }
    });

    let categories = Signal::derive(move || {
        let mut cats = Vec::<String>::new();
        for r in items.get() {
            if !cats.iter().any(|c| c == &r.category) {
                cats.push(r.category);
            }
        }
        cats
    });

    let filtered = Signal::derive(move || {
        let q = search.get().trim().to_lowercase();
        let cat = category_filter.get();
        items
            .get()
            .into_iter()
            .filter(|r| {
                if !cat.is_empty() && r.category != cat {
                    return false;
                }
                if !q.is_empty()
                    && !r.title.to_lowercase().contains(&q)
                    && !r.category.to_lowercase().contains(&q)
                    && !r.version.to_lowercase().contains(&q)
                {
                    return false;
                }
                true
            })
            .collect::<Vec<_>>()
    });

    let open_new = move || {
        error.set(None);
        info.set(None);
        editing_id.set(None);
        form_title.set(String::new());
        form_category.set("Règlement intérieur".to_string());
        form_version.set("1.0".to_string());
        form_published.set(true);
        form_html.set(
            "<h1>Article 1 — Objet</h1><p>Saisissez ici les règles et conditions de l'association…</p>".to_string(),
        );
        mode.set("edit".to_string());
    };

    let open_edit = move |reg: Regulation| {
        error.set(None);
        info.set(None);
        editing_id.set(Some(reg.id.clone()));
        form_title.set(reg.title.clone());
        form_category.set(reg.category.clone());
        form_version.set(reg.version.clone());
        form_published.set(reg.is_published);
        form_html.set(reg.content_html.clone());
        active_doc.set(Some(reg));
        mode.set("edit".to_string());
    };

    let open_read = move |reg: Regulation| {
        error.set(None);
        info.set(None);
        active_doc.set(Some(reg));
        mode.set("read".to_string());
    };

    let do_export_pdf = move |id: String| {
        busy.set(true);
        error.set(None);
        info.set(None);
        spawn_local(async move {
            match api::export_regulation_pdf(&id, None).await {
                Ok(path) => info.set(Some(format!("PDF généré : {path}"))),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let do_save = move || {
        let html = editor_ref
            .get_untracked()
            .map(|el| el.inner_html())
            .unwrap_or_else(|| form_html.get_untracked());
        form_html.set(html.clone());

        // Auto-derive title if the user typed directly in the document body and left Title blank
        let mut title = form_title.get_untracked().trim().to_string();
        if title.is_empty() {
            let plain = editor_ref
                .get_untracked()
                .and_then(|el| el.text_content())
                .unwrap_or_default();
            let first_line = plain
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("Règlement intérieur");
            title = first_line.chars().take(80).collect();
            form_title.set(title.clone());
        }

        let input = SaveRegulationInput {
            title: title.clone(),
            category: Some(form_category.get_untracked()),
            content_html: html,
            version: Some(form_version.get_untracked()),
            is_published: form_published.get_untracked(),
        };
        let id_opt = editing_id.get_untracked();
        busy.set(true);
        error.set(None);
        info.set(None);
        spawn_local(async move {
            let res = match id_opt {
                Some(id) => api::update_regulation(&id, &input).await,
                None => api::create_regulation(&input).await,
            };
            match res {
                Ok(saved) => {
                    editing_id.set(Some(saved.id.clone()));
                    active_doc.set(Some(saved.clone()));
                    items.update(|list| {
                        list.retain(|r| r.id != saved.id);
                        list.insert(0, saved.clone());
                    });
                    info.set(Some(format!(
                        "✓ Document « {} » enregistré et synchronisé.",
                        saved.title
                    )));
                    mode.set("list".to_string());
                    reload();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let confirm_delete = move || {
        let Some(target) = delete_target.get_untracked() else {
            return;
        };
        busy.set(true);
        delete_target.set(None);
        spawn_local(async move {
            match api::delete_regulation(&target.id).await {
                Ok(()) => {
                    info.set(Some(format!("Document « {} » supprimé.", target.title)));
                    if mode.get_untracked() != "list" {
                        mode.set("list".to_string());
                    }
                    reload();
                }
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    };

    let toolbar_btn = "inline-flex h-8 min-w-8 items-center justify-center rounded-lg border border-transparent px-2 text-xs font-semibold text-[var(--fg)] transition hover:border-[var(--border)] hover:bg-[color-mix(in_srgb,var(--fg)_8%,transparent)]";

    view! {
        <div class="mx-auto flex w-full max-w-6xl flex-col gap-5 pb-10">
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

            // ── LIST VIEW ────────────────────────────────────────────────────────
            <Show when=move || mode.get() == "list">
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div>
                        <h1 class="font-display text-3xl font-semibold">"Règlements & Conditions"</h1>
                        <p class="mt-1 text-sm text-[var(--muted)]">
                            "Consultez ou gérez les règlements intérieurs, statuts et conditions de l'association."
                        </p>
                    </div>
                    <Show when=move || can_write.get()>
                        <Button on_click=Callback::new(move |_| open_new())>
                            "+ Nouveau règlement"
                        </Button>
                    </Show>
                </div>

                <div class="flex flex-wrap items-end gap-3">
                    <div class="relative w-64 max-w-full">
                        <Input
                            label="Recherche"
                            placeholder="Titre, catégorie, version…"
                            value=search.into()
                            on_input=Callback::new(move |v| search.set(v))
                            class="w-full pr-9"
                        />
                        <Show when=move || !search.get().is_empty()>
                            <button
                                type="button"
                                class="absolute bottom-2 right-2 rounded-lg px-2 py-1 text-xs font-semibold text-[var(--muted)] hover:text-[var(--fg)]"
                                on:click=move |_| search.set(String::new())
                            >
                                "✕"
                            </button>
                        </Show>
                    </div>

                    <div class="flex flex-wrap gap-1.5">
                        <button
                            type="button"
                            class=move || {
                                if category_filter.get().is_empty() {
                                    "rounded-xl bg-[var(--brand)] px-3 py-2 text-xs font-semibold text-white"
                                } else {
                                    "rounded-xl border border-[var(--border)] px-3 py-2 text-xs font-semibold hover:bg-[color-mix(in_srgb,var(--fg)_6%,transparent)]"
                                }
                            }
                            on:click=move |_| category_filter.set(String::new())
                        >
                            "Tous"
                        </button>
                        <For
                            each=move || categories.get()
                            key=|c| c.clone()
                            children=move |cat| {
                                let c1 = cat.clone();
                                let c2 = cat.clone();
                                view! {
                                    <button
                                        type="button"
                                        class=move || {
                                            if category_filter.get() == c1 {
                                                "rounded-xl bg-[var(--brand)] px-3 py-2 text-xs font-semibold text-white"
                                            } else {
                                                "rounded-xl border border-[var(--border)] px-3 py-2 text-xs font-semibold hover:bg-[color-mix(in_srgb,var(--fg)_6%,transparent)]"
                                            }
                                        }
                                        on:click=move |_| category_filter.set(c2.clone())
                                    >
                                        {cat}
                                    </button>
                                }
                            }
                        />
                    </div>
                </div>

                <Show
                    when=move || !loading.get()
                    fallback=|| view! { <p class="text-sm text-[var(--muted)]">"Chargement des règlements…"</p> }
                >
                    <Show
                        when=move || !filtered.get().is_empty()
                        fallback=move || {
                            view! {
                                <div class="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--surface)] p-10 text-center">
                                    <p class="text-3xl">"📄"</p>
                                    <p class="mt-2 font-semibold">"Aucun règlement publié pour le moment"</p>
                                    <p class="mt-1 text-sm text-[var(--muted)]">
                                        {move || {
                                            if can_write.get() {
                                                "Cliquez sur « + Nouveau règlement » pour rédiger votre premier document."
                                            } else {
                                                "Les règlements et statuts de l'association apparaîtront ici dès publication."
                                            }
                                        }}
                                    </p>
                                </div>
                            }
                        }
                    >
                        <div class="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
                            <For
                                each=move || filtered.get()
                                key=|r| format!("{}:{}", r.id, r.updated_at)
                                children=move |reg| {
                                    let reg_read = reg.clone();
                                    let reg_edit = reg.clone();
                                    let reg_del = reg.clone();
                                    let id_pdf = reg.id.clone();
                                    let date_short: String = reg.updated_at.chars().take(10).collect();
                                    view! {
                                        <div class="flex flex-col justify-between rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 shadow-sm transition hover:border-[var(--brand)]">
                                            <div class="space-y-2.5">
                                                <div class="flex items-start justify-between gap-2">
                                                    <span class="inline-flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[color-mix(in_srgb,var(--brand)_12%,transparent)] text-xl">
                                                        "📄"
                                                    </span>
                                                    <div class="flex flex-wrap items-center justify-end gap-1.5">
                                                        <span class="rounded-lg bg-[color-mix(in_srgb,var(--fg)_8%,transparent)] px-2 py-0.5 text-[11px] font-semibold">
                                                            {format!("v{}", reg.version)}
                                                        </span>
                                                        <Show when=move || !reg.is_published>
                                                            <span class="rounded-lg bg-amber-500/20 px-2 py-0.5 text-[11px] font-semibold text-amber-700 dark:text-amber-300">
                                                                "Brouillon"
                                                            </span>
                                                        </Show>
                                                    </div>
                                                </div>
                                                <div>
                                                    <p class="text-xs font-medium text-[var(--brand)]">{reg.category.clone()}</p>
                                                    <h2 class="mt-0.5 line-clamp-2 font-display text-lg font-semibold">{reg.title.clone()}</h2>
                                                </div>
                                                <p class="text-xs text-[var(--muted)]">
                                                    {format!("Mis à jour le {date_short}")}
                                                </p>
                                            </div>

                                            <div class="mt-4 flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-3">
                                                <Button
                                                    variant=ButtonVariant::Secondary
                                                    class="!min-h-8 !px-3 !py-1 text-xs"
                                                    on_click=Callback::new(move |_| open_read(reg_read.clone()))
                                                >
                                                    "Consulter"
                                                </Button>
                                                <Button
                                                    variant=ButtonVariant::Secondary
                                                    class="!min-h-8 !px-3 !py-1 text-xs"
                                                    on_click=Callback::new(move |_| do_export_pdf(id_pdf.clone()))
                                                >
                                                    "⬇ PDF"
                                                </Button>
                                                <Show when=move || can_write.get()>
                                                    <Button
                                                        class="!min-h-8 !px-3 !py-1 text-xs"
                                                        on_click=Callback::new({
                                                            let r = reg_edit.clone();
                                                            move |_| open_edit(r.clone())
                                                        })
                                                    >
                                                        "✎ Modifier"
                                                    </Button>
                                                    <Button
                                                        variant=ButtonVariant::Danger
                                                        class="!min-h-8 !px-2.5 !py-1 text-xs"
                                                        on_click=Callback::new({
                                                            let r = reg_del.clone();
                                                            move |_| delete_target.set(Some(r.clone()))
                                                        })
                                                    >
                                                        "🗑"
                                                    </Button>
                                                </Show>
                                            </div>
                                        </div>
                                    }
                                }
                            />
                        </div>
                    </Show>
                </Show>
            </Show>

            // ── READER VIEW (Members & Staff) ────────────────────────────────────
            <Show when=move || mode.get() == "read">
                {move || {
                    let Some(doc) = active_doc.get() else {
                        return view! { <div></div> }.into_any();
                    };
                    let id_pdf = doc.id.clone();
                    let doc_edit = doc.clone();
                    let date_short: String = doc.updated_at.chars().take(10).collect();
                    view! {
                        <div class="space-y-4">
                            <div class="flex flex-wrap items-center justify-between gap-2">
                                <Button
                                    variant=ButtonVariant::Secondary
                                    on_click=Callback::new(move |_| mode.set("list".to_string()))
                                >
                                    "← Retour aux règlements"
                                </Button>
                                <div class="flex flex-wrap items-center gap-2">
                                    <Button
                                        variant=ButtonVariant::Secondary
                                        on_click=Callback::new(move |_| do_export_pdf(id_pdf.clone()))
                                    >
                                        "⬇ Télécharger PDF"
                                    </Button>
                                    <Show when=move || can_write.get()>
                                        <Button on_click=Callback::new({
                                            let d = doc_edit.clone();
                                            move |_| open_edit(d.clone())
                                        })>
                                            "✎ Modifier"
                                        </Button>
                                    </Show>
                                </div>
                            </div>

                            <div class="mx-auto max-w-[210mm] rounded-2xl border border-[var(--border)] bg-white p-6 text-zinc-900 shadow-lg sm:p-12">
                                <div class="border-b-2 border-[var(--brand)] pb-4">
                                    <p class="text-xs font-bold uppercase tracking-wider text-[var(--brand)]">
                                        {doc.category.clone()}
                                    </p>
                                    <h1 class="mt-1 font-display text-2xl font-bold sm:text-3xl">
                                        {doc.title.clone()}
                                    </h1>
                                    <p class="mt-1 text-xs text-zinc-500">
                                        {format!("Version {} · Mis à jour le {}", doc.version, date_short)}
                                    </p>
                                </div>
                                <div
                                    class="prose mt-6 max-w-none space-y-3 text-[15px] leading-relaxed [&_h1]:mt-5 [&_h1]:text-xl [&_h1]:font-bold [&_h2]:mt-4 [&_h2]:text-lg [&_h2]:font-bold [&_h3]:mt-3 [&_h3]:text-base [&_h3]:font-semibold [&_ol]:list-decimal [&_ol]:pl-6 [&_ul]:list-disc [&_ul]:pl-6"
                                    inner_html=doc.content_html.clone()
                                />
                            </div>
                        </div>
                    }.into_any()
                }}
            </Show>

            // ── WORD / DOCS-STYLE EDITOR VIEW (Staff with regulations:write) ─────
            <Show when=move || mode.get() == "edit">
                <div class="space-y-4">
                    <div class="flex flex-wrap items-center justify-between gap-2">
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| {
                                mode.set("list".to_string());
                                reload();
                            })
                        >
                            "← Retour aux règlements"
                        </Button>
                        <div class="flex flex-wrap items-center gap-2">
                            <Show when=move || editing_id.get().is_some()>
                                <Button
                                    variant=ButtonVariant::Secondary
                                    on_click=Callback::new(move |_| {
                                        if let Some(id) = editing_id.get_untracked() {
                                            do_export_pdf(id);
                                        }
                                    })
                                >
                                    "⬇ PDF"
                                </Button>
                            </Show>
                            <Button
                                on_click=Callback::new(move |_| {
                                    if !busy.get_untracked() {
                                        do_save();
                                    }
                                })
                            >
                                {move || if busy.get() { "Enregistrement…" } else { "💾 Enregistrer" }}
                            </Button>
                        </div>
                    </div>

                    // Metadata bar
                    <div class="grid gap-3 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-4 sm:grid-cols-12">
                        <div class="sm:col-span-5">
                            <Input
                                label="Titre du document"
                                placeholder="ex. Règlement intérieur de l'association"
                                value=form_title.into()
                                on_input=Callback::new(move |v| form_title.set(v))
                            />
                        </div>
                        <div class="sm:col-span-3">
                            <Input
                                label="Catégorie"
                                placeholder="Règlement intérieur"
                                value=form_category.into()
                                on_input=Callback::new(move |v| form_category.set(v))
                            />
                        </div>
                        <div class="sm:col-span-2">
                            <Input
                                label="Version"
                                placeholder="1.0"
                                value=form_version.into()
                                on_input=Callback::new(move |v| form_version.set(v))
                            />
                        </div>
                        <div class="flex items-end pb-2 sm:col-span-2">
                            <label class="flex cursor-pointer items-center gap-2 text-sm font-medium">
                                <input
                                    type="checkbox"
                                    class="h-4 w-4 accent-[var(--brand)]"
                                    prop:checked=move || form_published.get()
                                    on:change=move |ev| {
                                        if let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok()) {
                                            form_published.set(el.checked());
                                        }
                                    }
                                />
                                <span>"Publié"</span>
                            </label>
                        </div>
                    </div>

                    // Microsoft Word / Docs-style Formatting Ribbon (sticky flush to top-0)
                    <div class="sticky top-0 z-30 flex flex-wrap items-center gap-1 rounded-2xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2 shadow-md">
                        <select
                            class="h-8 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-xs font-medium text-[var(--fg)]"
                            title="Police"
                            on:change=move |ev| {
                                let v = event_target_value(&ev);
                                if !v.is_empty() {
                                    exec_editor_cmd("fontName", Some(&v));
                                }
                            }
                        >
                            <option value="Segoe UI, Arial, sans-serif">"Sans-serif"</option>
                            <option value="Arial, sans-serif">"Arial"</option>
                            <option value="Georgia, serif">"Georgia"</option>
                            <option value="Times New Roman, serif">"Times New Roman"</option>
                            <option value="Verdana, sans-serif">"Verdana"</option>
                            <option value="Courier New, monospace">"Courier New"</option>
                        </select>
                        <select
                            class="h-8 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-xs font-medium text-[var(--fg)]"
                            title="Taille du texte"
                            on:change=move |ev| {
                                let v = event_target_value(&ev);
                                if !v.is_empty() {
                                    exec_editor_cmd("fontSize", Some(&v));
                                }
                            }
                        >
                            <option value="">"Taille"</option>
                            <option value="1">"10 pt"</option>
                            <option value="2">"12 pt"</option>
                            <option value="3">"14 pt (Normal)"</option>
                            <option value="4">"16 pt"</option>
                            <option value="5">"18 pt"</option>
                            <option value="6">"24 pt"</option>
                            <option value="7">"32 pt"</option>
                        </select>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <button type="button" class=toolbar_btn title="Titre 1" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("formatBlock", Some("H1")); }>"H1"</button>
                        <button type="button" class=toolbar_btn title="Titre 2" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("formatBlock", Some("H2")); }>"H2"</button>
                        <button type="button" class=toolbar_btn title="Titre 3" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("formatBlock", Some("H3")); }>"H3"</button>
                        <button type="button" class=toolbar_btn title="Paragraphe normal" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("formatBlock", Some("P")); }>"P"</button>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <button type="button" class=toolbar_btn title="Gras (Ctrl+B)" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("bold", None); }><b>"B"</b></button>
                        <button type="button" class=toolbar_btn title="Italique (Ctrl+I)" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("italic", None); }><i>"I"</i></button>
                        <button type="button" class=toolbar_btn title="Souligné (Ctrl+U)" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("underline", None); }><u>"U"</u></button>
                        <button type="button" class=toolbar_btn title="Barré" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("strikeThrough", None); }><s>"S"</s></button>
                        <button type="button" class=toolbar_btn title="Exposant" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("superscript", None); }>"x²"</button>
                        <button type="button" class=toolbar_btn title="Indice" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("subscript", None); }>"x₂"</button>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <label class="inline-flex h-8 cursor-pointer items-center gap-1 rounded-lg border border-transparent px-1.5 text-xs font-bold hover:border-[var(--border)] hover:bg-[color-mix(in_srgb,var(--fg)_8%,transparent)]" title="Couleur du texte">
                            <span style=move || format!("border-bottom: 3px solid {}", text_color.get())>"A"</span>
                            <input
                                type="color"
                                class="h-5 w-5 cursor-pointer border-0 bg-transparent p-0"
                                prop:value=move || text_color.get()
                                on:input=move |ev| {
                                    let c = event_target_value(&ev);
                                    text_color.set(c.clone());
                                    exec_editor_cmd("foreColor", Some(&c));
                                }
                            />
                        </label>
                        <label class="inline-flex h-8 cursor-pointer items-center gap-1 rounded-lg border border-transparent px-1.5 text-xs font-bold hover:border-[var(--border)] hover:bg-[color-mix(in_srgb,var(--fg)_8%,transparent)]" title="Surligner">
                            <span style=move || format!("background:{};padding:0 3px;border-radius:3px;color:#111", bg_color.get())>"ab"</span>
                            <input
                                type="color"
                                class="h-5 w-5 cursor-pointer border-0 bg-transparent p-0"
                                prop:value=move || bg_color.get()
                                on:input=move |ev| {
                                    let c = event_target_value(&ev);
                                    bg_color.set(c.clone());
                                    exec_editor_cmd("hiliteColor", Some(&c));
                                }
                            />
                        </label>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <button type="button" class=toolbar_btn title="Aligner à gauche" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("justifyLeft", None); }>"⫷"</button>
                        <button type="button" class=toolbar_btn title="Centrer" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("justifyCenter", None); }>"≡"</button>
                        <button type="button" class=toolbar_btn title="Aligner à droite" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("justifyRight", None); }>"⫸"</button>
                        <button type="button" class=toolbar_btn title="Justifier" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("justifyFull", None); }>"▤"</button>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <button type="button" class=toolbar_btn title="Liste à puces" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("insertUnorderedList", None); }>"• Liste"</button>
                        <button type="button" class=toolbar_btn title="Liste numérotée" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("insertOrderedList", None); }>"1. Liste"</button>
                        <button type="button" class=toolbar_btn title="Retrait +" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("indent", None); }>"⇥"</button>
                        <button type="button" class=toolbar_btn title="Retrait -" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("outdent", None); }>"⇤"</button>
                        <button type="button" class=toolbar_btn title="Citation" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("formatBlock", Some("BLOCKQUOTE")); }>"❝"</button>
                        <button
                            type="button"
                            class=toolbar_btn
                            title="Insérer un tableau 3×2"
                            on:mousedown=move |ev| {
                                ev.prevent_default();
                                exec_editor_cmd(
                                    "insertHTML",
                                    Some("<table style=\"width:100%;border-collapse:collapse;margin:12px 0\"><tr><th style=\"border:1px solid #cbd5e1;padding:6px;background:#f8fafc\">Colonne 1</th><th style=\"border:1px solid #cbd5e1;padding:6px;background:#f8fafc\">Colonne 2</th><th style=\"border:1px solid #cbd5e1;padding:6px;background:#f8fafc\">Colonne 3</th></tr><tr><td style=\"border:1px solid #cbd5e1;padding:6px\">…</td><td style=\"border:1px solid #cbd5e1;padding:6px\">…</td><td style=\"border:1px solid #cbd5e1;padding:6px\">…</td></tr></table><p><br></p>"),
                                );
                            }
                        >
                            "⊞ Tableau"
                        </button>
                        <button type="button" class=toolbar_btn title="Ligne horizontale" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("insertHorizontalRule", None); }>"―"</button>
                        <span class="mx-1 h-5 w-px bg-[var(--border)]"></span>
                        <button type="button" class=toolbar_btn title="Annuler (Ctrl+Z)" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("undo", None); }>"↶"</button>
                        <button type="button" class=toolbar_btn title="Rétablir (Ctrl+Y)" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("redo", None); }>"↷"</button>
                        <button type="button" class=toolbar_btn title="Effacer la mise en forme" on:mousedown=move |ev| { ev.prevent_default(); exec_editor_cmd("removeFormat", None); }>"Tx"</button>
                        <button
                            type="button"
                            class="ml-auto inline-flex h-8 items-center gap-1 rounded-lg bg-[var(--brand)] px-3 text-xs font-semibold text-white hover:brightness-110"
                            on:click=move |_| {
                                if !busy.get_untracked() {
                                    do_save();
                                }
                            }
                        >
                            {move || if busy.get() { "…" } else { "💾 Enregistrer" }}
                        </button>
                    </div>

                    // Centered A4 Word/Docs paper workspace (with Word-style right-click context menu)
                    <div
                        class="rounded-2xl border border-[var(--border)] bg-[color-mix(in_srgb,var(--fg)_4%,transparent)] p-4 sm:p-8"
                        on:click=move |_| ctx_menu.set(None)
                    >
                        <div
                            node_ref=editor_ref
                            contenteditable="true"
                            class="mx-auto min-h-[540px] max-w-[210mm] rounded-xl border border-zinc-200 bg-white p-6 text-[15px] leading-relaxed text-zinc-900 shadow-lg focus:outline-none focus:ring-2 focus:ring-[var(--brand)] sm:p-12 [&_blockquote]:border-l-4 [&_blockquote]:border-[var(--brand)] [&_blockquote]:pl-4 [&_blockquote]:italic [&_h1]:mt-4 [&_h1]:text-2xl [&_h1]:font-bold [&_h2]:mt-3 [&_h2]:text-xl [&_h2]:font-bold [&_h3]:mt-2 [&_h3]:text-lg [&_h3]:font-semibold [&_ol]:list-decimal [&_ol]:pl-6 [&_ul]:list-disc [&_ul]:pl-6"
                            on:contextmenu=move |ev: web_sys::MouseEvent| {
                                ev.prevent_default();
                                ctx_menu.set(Some((ev.client_x(), ev.client_y())));
                            }
                            on:keydown=move |ev: web_sys::KeyboardEvent| {
                                if ev.key() == "Escape" {
                                    ctx_menu.set(None);
                                }
                            }
                            on:input=move |_| {
                                if let Some(el) = editor_ref.get_untracked() {
                                    form_html.set(el.inner_html());
                                }
                            }
                        />
                    </div>

                    // Floating Word-style right-click context menu
                    <Show when=move || ctx_menu.get().is_some()>
                        {move || {
                            let (x, y) = ctx_menu.get().unwrap_or((100, 100));
                            let style_pos = format!("left: {}px; top: {}px;", x.max(8), y.max(8));
                            let menu_item = "flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs font-medium text-[var(--fg)] hover:bg-[color-mix(in_srgb,var(--fg)_8%,transparent)]";
                            view! {
                                <div
                                    class="fixed z-50 w-52 rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] p-1.5 shadow-2xl"
                                    style=style_pos
                                    on:mousedown=move |ev| ev.prevent_default()
                                >
                                    <div class="mb-1 flex items-center justify-between gap-1 border-b border-[var(--border)] pb-1.5">
                                        <button type="button" class=toolbar_btn title="Gras" on:click=move |_| { exec_editor_cmd("bold", None); ctx_menu.set(None); }><b>"B"</b></button>
                                        <button type="button" class=toolbar_btn title="Italique" on:click=move |_| { exec_editor_cmd("italic", None); ctx_menu.set(None); }><i>"I"</i></button>
                                        <button type="button" class=toolbar_btn title="Souligné" on:click=move |_| { exec_editor_cmd("underline", None); ctx_menu.set(None); }><u>"U"</u></button>
                                        <button type="button" class=toolbar_btn title="Barré" on:click=move |_| { exec_editor_cmd("strikeThrough", None); ctx_menu.set(None); }><s>"S"</s></button>
                                        <button type="button" class=toolbar_btn title="Surligner" on:click=move |_| { exec_editor_cmd("hiliteColor", Some(&bg_color.get_untracked())); ctx_menu.set(None); }>"🖍"</button>
                                    </div>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("cut", None); ctx_menu.set(None); }>"✂ Couper"</button>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("copy", None); ctx_menu.set(None); }>"📋 Copier"</button>
                                    <div class="my-1 h-px bg-[var(--border)]"></div>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("insertUnorderedList", None); ctx_menu.set(None); }>"• Liste à puces"</button>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("insertOrderedList", None); ctx_menu.set(None); }>"1. Liste numérotée"</button>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("justifyCenter", None); ctx_menu.set(None); }>"≡ Centrer"</button>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("justifyFull", None); ctx_menu.set(None); }>"▤ Justifier"</button>
                                    <div class="my-1 h-px bg-[var(--border)]"></div>
                                    <button type="button" class=menu_item on:click=move |_| { exec_editor_cmd("removeFormat", None); ctx_menu.set(None); }>"Tx Effacer la mise en forme"</button>
                                </div>
                            }
                        }}
                    </Show>
                </div>
            </Show>

            // Delete confirmation modal
            <Modal
                open=Signal::derive(move || delete_target.get().is_some())
                on_close=Callback::new(move |_| delete_target.set(None))
                title="Supprimer ce règlement ?"
            >
                <div class="space-y-4">
                    <p class="text-sm text-[var(--muted)]">
                        {move || {
                            delete_target
                                .get()
                                .map(|r| format!("Voulez-vous vraiment supprimer « {} » ? Cette action est irréversible.", r.title))
                                .unwrap_or_default()
                        }}
                    </p>
                    <div class="flex justify-end gap-2">
                        <Button
                            variant=ButtonVariant::Secondary
                            on_click=Callback::new(move |_| delete_target.set(None))
                        >
                            "Annuler"
                        </Button>
                        <Button
                            variant=ButtonVariant::Danger
                            on_click=Callback::new(move |_| confirm_delete())
                        >
                            "Supprimer"
                        </Button>
                    </div>
                </div>
            </Modal>
        </div>
    }
}
