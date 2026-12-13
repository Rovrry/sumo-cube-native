//! About dialog (`adw::AboutDialog`) and strict attribution-only external URL launcher.

use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use sumo_core::AppLocale;

/// Strictly audited HTTPS attribution URLs permitted to be opened externally.
pub const ALLOWED_EXTERNAL_URLS: [&str; 3] = [
    "https://github.com/Kidd-ing/CubeBase",
    "https://github.com/bazingamc/cubebridge",
    "https://opensource.org/licenses/MIT",
];

/// Returns `true` iff `url` exactly matches one of the 3 attribution HTTPS URLs
/// (allowing an optional single trailing slash).
pub fn is_allowed_external_url(url: &str) -> bool {
    let normalized = url.strip_suffix('/').unwrap_or(url);
    ALLOWED_EXTERNAL_URLS.contains(&normalized)
}

/// Opens `url` in the system browser via `gtk4::UriLauncher` only if allowed by [`is_allowed_external_url`].
pub fn open_external_url(parent: Option<&impl IsA<gtk4::Window>>, url: &str) -> bool {
    if !is_allowed_external_url(url) {
        return false;
    }

    let launcher = gtk4::UriLauncher::new(url);
    launcher.launch(parent, gio::Cancellable::NONE, |res| {
        if let Err(err) = res {
            eprintln!("[sumo-app] UriLauncher failed: {err}");
        }
    });
    true
}

/// Builds and presents the `adw::AboutDialog` with upstream open-source credits and MIT legal notice.
pub fn present_about_dialog(
    parent: &impl IsA<gtk4::Widget>,
    locale: AppLocale,
    toast_overlay: Option<&adw::ToastOverlay>,
) {
    let is_en = locale == AppLocale::EnUs;

    let dialog = adw::AboutDialog::new();
    dialog.set_application_name(if is_en { "SuMo Cube" } else { "素魔 (SuMo)" });
    dialog.set_application_icon("io.github.rovrry.sumo-cube");
    dialog.set_version(sumo_core::core_version());
    dialog.set_developer_name("SuMo Contributors");
    dialog.set_developers(&["SuMo Contributors"]);
    dialog.set_license_type(gtk4::License::MitX11);
    dialog.set_copyright("© 2026 SuMo Contributors");
    dialog.set_comments(if is_en {
        "Pure-offline native Linux speedcubing algorithm workbench (344 cases across 2x2/3x3/4x4), OpenGL MagLev 3D player, and WCA 1.0s hold timer. Zero telemetry."
    } else {
        "纯离线原生 Linux 魔方公式库工作台（2×2/3×3/4×4 共 344 态）、OpenGL 3D 磁悬浮演示与 WCA 1.0s 长按计时器。零遥测、零云端上传。"
    });

    dialog.add_acknowledgement_section(
        Some(if is_en {
            "Upstream Inspiration"
        } else {
            "上游开源致谢"
        }),
        &[
            "Kidd-ing / CubeBase (MIT)",
            "bazingamc / CubeBridge",
            "Speedcubing Community",
        ],
    );

    dialog.add_legal_section(
        "Kidd-ing / CubeBase (Move SVG Assets & Data Model Inspiration)",
        Some("Copyright (c) 2026 Kidd-ing"),
        gtk4::License::MitX11,
        None,
    );

    dialog.add_link(
        if is_en {
            "Upstream Inspiration: Kidd-ing/CubeBase"
        } else {
            "访问上游仓库 Kidd-ing/CubeBase"
        },
        ALLOWED_EXTERNAL_URLS[0],
    );
    dialog.add_link(
        if is_en {
            "Smart Cube Reference: bazingamc/cubebridge"
        } else {
            "智能魔方协议参考 CubeBridge"
        },
        ALLOWED_EXTERNAL_URLS[1],
    );
    dialog.add_link(
        if is_en {
            "MIT Open-Source License"
        } else {
            "查看 MIT 开源协议"
        },
        ALLOWED_EXTERNAL_URLS[2],
    );

    let root_window = parent
        .as_ref()
        .root()
        .and_then(|root| root.downcast::<gtk4::Window>().ok());
    let toast_weak = toast_overlay.map(adw::ToastOverlay::downgrade);

    dialog.connect_activate_link(move |_, uri| {
        if open_external_url(root_window.as_ref(), uri) {
            return true;
        }
        if let Some(overlay) = toast_weak.as_ref().and_then(glib::WeakRef::upgrade) {
            let msg = if is_en {
                "Blocked unapproved external link"
            } else {
                "已拦截非白名单外部链接"
            };
            overlay.add_toast(adw::Toast::new(msg));
        }
        true
    });

    dialog.present(Some(parent));
}
