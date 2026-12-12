//! Entry point for the SuMo GTK4 / libadwaita Linux desktop application.

fn main() {
    let _ = (
        sumo_core::core_version(),
        sumo_storage::storage_version(),
        sumo_services::services_version(),
        sumo_gl::gl_version(),
    );
}
