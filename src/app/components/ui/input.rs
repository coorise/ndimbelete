use leptos::prelude::*;

use crate::app::i18n::use_i18n;
use crate::app::lib::cn;

#[component]
pub fn Input(
    #[prop(optional)] id: &'static str,
    #[prop(optional)] label: &'static str,
    /// When set, resolves via i18n and takes precedence over `label`.
    #[prop(optional)] label_key: &'static str,
    #[prop(optional)] r#type: &'static str,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] placeholder_key: &'static str,
    #[prop(optional)] value: Option<Signal<String>>,
    #[prop(optional)] on_input: Option<Callback<String>>,
    #[prop(optional)] disabled: bool,
    /// Reactive disabled override (takes precedence when set).
    #[prop(optional)] disabled_signal: Option<Signal<bool>>,
    #[prop(optional)] class: &'static str,
    #[prop(optional)] required: bool,
) -> impl IntoView {
    let i18n = use_i18n();
    let ty = if r#type.is_empty() { "text" } else { r#type };
    let is_password = ty == "password";
    let show_password = RwSignal::new(false);
    let input_cls = cn(&[
        "tap-target w-full rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2.5 text-base text-[var(--fg)] placeholder:text-[var(--muted)] focus:border-[var(--brand)] focus:outline-none focus:ring-2 focus:ring-[color-mix(in_srgb,var(--brand)_35%,transparent)]",
        if is_password { "pr-11" } else { "" },
        class,
    ]);
    let has_label = !label_key.is_empty() || !label.is_empty();

    view! {
        <label class="flex w-full flex-col gap-1.5 text-sm font-medium text-[var(--fg)]">
            <Show when=move || has_label>
                <span>
                    {move || {
                        if !label_key.is_empty() {
                            i18n.t(label_key)
                        } else {
                            label.to_string()
                        }
                    }}
                </span>
            </Show>
            <div class="relative w-full">
                <input
                    id=id
                    type=move || {
                        if is_password && show_password.get() {
                            "text"
                        } else {
                            ty
                        }
                    }
                    class=input_cls
                    placeholder=move || {
                        if !placeholder_key.is_empty() {
                            i18n.t(placeholder_key)
                        } else {
                            placeholder.to_string()
                        }
                    }
                    prop:disabled=move || {
                        disabled_signal
                            .map(|s| s.get())
                            .unwrap_or(disabled)
                    }
                    prop:required=required
                    prop:value=move || value.map(|v| v.get()).unwrap_or_default()
                    on:input=move |ev| {
                        let v = event_target_value(&ev);
                        if let Some(cb) = on_input {
                            cb.run(v);
                        }
                    }
                />
                <Show when=move || is_password>
                    <button
                        type="button"
                        tabindex="-1"
                        class="absolute right-2 top-1/2 -translate-y-1/2 rounded-lg p-1.5 text-[var(--muted)] transition hover:bg-[color-mix(in_srgb,var(--fg)_8%,transparent)] hover:text-[var(--fg)]"
                        aria-label=move || {
                            if show_password.get() {
                                "Masquer le mot de passe"
                            } else {
                                "Afficher le mot de passe"
                            }
                        }
                        title=move || {
                            if show_password.get() {
                                "Masquer"
                            } else {
                                "Afficher"
                            }
                        }
                        on:click=move |ev| {
                            ev.prevent_default();
                            show_password.update(|v| *v = !*v);
                        }
                    >
                        {move || {
                            if show_password.get() {
                                view! {
                                    <svg xmlns="http://www.w3.org/2000/svg" class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94"/>
                                        <path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19"/>
                                        <line x1="1" y1="1" x2="23" y2="23"/>
                                    </svg>
                                }.into_any()
                            } else {
                                view! {
                                    <svg xmlns="http://www.w3.org/2000/svg" class="h-5 w-5" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
                                        <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/>
                                        <circle cx="12" cy="12" r="3"/>
                                    </svg>
                                }.into_any()
                            }
                        }}
                    </button>
                </Show>
            </div>
        </label>
    }
}

#[component]
pub fn TextArea(
    #[prop(optional)] label: &'static str,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] value: Option<Signal<String>>,
    #[prop(optional)] on_input: Option<Callback<String>>,
    #[prop(optional)] rows: u32,
    #[prop(optional)] class: &'static str,
) -> impl IntoView {
    let r = if rows == 0 { 3 } else { rows };
    view! {
        <label class="flex w-full flex-col gap-1.5 text-sm font-medium text-[var(--fg)]">
            {(!label.is_empty()).then(|| view! { <span>{label}</span> })}
            <textarea
                class=cn(&[
                    "w-full rounded-xl border border-[var(--border)] bg-[var(--bg-elevated)] px-3 py-2.5 text-base text-[var(--fg)] focus:border-[var(--brand)] focus:outline-none focus:ring-2 focus:ring-[color-mix(in_srgb,var(--brand)_35%,transparent)]",
                    class,
                ])
                placeholder=placeholder
                rows=r
                prop:value=move || value.map(|v| v.get()).unwrap_or_default()
                on:input=move |ev| {
                    let v = event_target_value(&ev);
                    if let Some(cb) = on_input {
                        cb.run(v);
                    }
                }
            />
        </label>
    }
}
