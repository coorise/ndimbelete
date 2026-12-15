use leptos::prelude::*;
use leptos_router::components::{Outlet, A};
use leptos_router::hooks::{use_location, use_navigate};
use wasm_bindgen::JsCast;

use crate::app::components::layout::{Navbar, Sidebar};
use crate::app::components::onboarding::OnboardingTour;
use crate::app::components::ui::TableFullscreenCloseButton;
use crate::app::components::updates::UpdateCheckModal;
use crate::app::hooks::{provide_table_fullscreen, use_auth, use_table_fullscreen};
use crate::app::i18n::use_i18n;
use crate::app::lib::{api, apply_font_scale, apply_theme_color, can_see_nav, cn};

const MOBILE_NAV: &[(&str, &str, &str)] = &[
    ("/app", "O", "Accueil"),
    ("/app/planning", "L", "Planning"),
    ("/app/cotisations", "C", "Cotis."),
    ("/app/profile", "U", "Profil"),
    ("/app/collaboration", "G", "Sync"),
];

const SIDEBAR_KEY: &str = "ndimbelente.sidebarCollapsed";

fn load_collapsed() -> bool {
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .and_then(|ls| ls.get_item(SIDEBAR_KEY).ok().flatten())
        .map(|v| v == "1" || v == "true")
        .unwrap_or(false)
}

fn persist_collapsed(v: bool) {
    if let Some(ls) = web_sys::window().and_then(|w| w.local_storage().ok().flatten()) {
        let _ = ls.set_item(SIDEBAR_KEY, if v { "1" } else { "0" });
    }
}

#[component]
pub fn DashboardShell() -> impl IntoView {
    let auth = use_auth();
    let i18n = use_i18n();
    let navigate = use_navigate();
    let nav_open = RwSignal::new(false);
    let collapsed = RwSignal::new(load_collapsed());
    let update_open = RwSignal::new(false);
    let version_label = RwSignal::new("…".to_string());

    provide_table_fullscreen();
    let fs = use_table_fullscreen();
    let location = use_location();

    Effect::new(move |_| {
        persist_collapsed(collapsed.get());
    });

    // Leave table fullscreen when changing routes.
    Effect::new(move |_| {
        let _ = location.pathname.get();
        fs.active.set(false);
    });

    // Escape exits table fullscreen.
    Effect::new(move |_| {
        let Some(window) = web_sys::window() else {
            return;
        };
        let Some(document) = window.document() else {
            return;
        };
        let handler = wasm_bindgen::closure::Closure::wrap(Box::new(move |ev: web_sys::KeyboardEvent| {
            if ev.key() == "Escape" && fs.active.get_untracked() {
                fs.active.set(false);
            }
        }) as Box<dyn FnMut(_)>);
        let _ = document.add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref());
        handler.forget();
    });

    Effect::new({
        let navigate = navigate.clone();
        move |_| {
            if !auth.loading.get() && auth.session.get().is_none() {
                navigate("/login", Default::default());
            }
        }
    });

    Effect::new(move |_| {
        if auth.session.get().is_some() {
            leptos::task::spawn_local(async move {
                if let Ok(s) = api::get_settings().await {
                    apply_font_scale(s.font_scale);
                    apply_theme_color(&s.theme_color);
                }
            });
        }
    });

    // Version label + quiet update check on login / reload.
    Effect::new(move |_| {
        if auth.session.get().is_none() {
            return;
        }
        leptos::task::spawn_local(async move {
            if let Ok(v) = api::get_app_version_info().await {
                version_label.set(format!("v{} · {}", v.version, v.channel));
            }
            if !api::is_web_mode() {
                match api::check_for_update().await {
                    Ok(u) if u.available => {
                        update_open.set(true);
                    }
                    _ => {}
                }
            }
        });
    });

    view! {
        <Show
            when=move || !auth.loading.get() && auth.session.get().is_some()
            fallback=move || {
                view! {
                    <div class="grid min-h-screen place-items-center text-lg text-[var(--muted)]">
                        {move || i18n.t("shell.loading")}
                    </div>
                }
            }
        >
            <div class=move || {
                let fullscreen = fs.active.get();
                cn(&[
                    "min-h-screen lg:h-screen lg:overflow-hidden",
                    if fullscreen {
                        "flex flex-col"
                    } else {
                        "lg:grid"
                    },
                    if fullscreen {
                        ""
                    } else if collapsed.get() {
                        "lg:grid-cols-[4.5rem_1fr]"
                    } else {
                        "lg:grid-cols-[18rem_1fr]"
                    },
                ])
            }>
                <Show when=move || !fs.active.get()>
                    <Show when=move || nav_open.get()>
                        <div
                            class="fixed inset-0 z-20 bg-black/40 lg:hidden"
                            on:click=move |_| nav_open.set(false)
                        ></div>
                    </Show>
                    <Sidebar
                        open=nav_open.into()
                        collapsed=collapsed.into()
                        on_navigate=Callback::new(move |_| nav_open.set(false))
                        on_check_update=Callback::new(move |_| {
                            update_open.set(true);
                        })
                        version_label=version_label.into()
                    />
                </Show>
                <div class="flex min-h-0 min-w-0 flex-1 flex-col lg:h-screen lg:overflow-hidden">
                    <Show when=move || !fs.active.get()>
                        <Navbar
                            on_toggle_nav=Callback::new(move |_| {
                                nav_open.update(|v| *v = !*v);
                            })
                            on_toggle_collapse=Callback::new(move |_| {
                                collapsed.update(|v| *v = !*v);
                            })
                        />
                    </Show>
                    <main class=move || {
                        cn(&[
                            "flex min-h-0 flex-1 flex-col overflow-y-auto",
                            if fs.active.get() {
                                "p-3 sm:p-4"
                            } else {
                                "p-3 pb-20 sm:p-5 sm:pb-20 lg:p-6 lg:pb-6"
                            },
                        ])
                    }>
                        <Outlet />
                    </main>
                    <Show when=move || !fs.active.get()>
                        <nav
                            class="fixed inset-x-0 bottom-0 z-30 flex items-center justify-around border-t border-[var(--border)] bg-[color-mix(in_srgb,var(--bg-elevated)_95%,transparent)] px-1 py-1.5 backdrop-blur-md lg:hidden"
                            aria-label="Navigation mobile"
                        >
                            {move || {
                                let perms = auth
                                    .session
                                    .get()
                                    .map(|s| s.permissions)
                                    .unwrap_or_default();
                                let path = location.pathname.get();
                                MOBILE_NAV
                                    .iter()
                                    .copied()
                                    .filter(|(href, _, _)| can_see_nav(&perms, href))
                                    .map(|(href, badge, short_label)| {
                                        let active = if href == "/app" {
                                            path == "/app" || path == "/app/"
                                        } else {
                                            path.starts_with(href)
                                        };
                                        let cls = cn(&[
                                            "flex min-w-[3.5rem] flex-col items-center gap-0.5 rounded-xl px-2 py-1 text-[11px] font-semibold transition",
                                            if active {
                                                "bg-[var(--brand)] text-white"
                                            } else {
                                                "text-[var(--muted)] hover:text-[var(--fg)]"
                                            },
                                        ]);
                                        view! {
                                            <A href=href attr:class=cls>
                                                <span class="text-xs font-bold">{badge}</span>
                                                <span>{short_label}</span>
                                            </A>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </nav>
                    </Show>
                </div>
                <TableFullscreenCloseButton />
            </div>
            <UpdateCheckModal open=update_open auto_check=true />
            <OnboardingTour />
        </Show>
    }
}
