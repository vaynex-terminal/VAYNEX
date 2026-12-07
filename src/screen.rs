pub mod alert_dialog;
pub mod dashboard;
pub mod oi_settings;
pub mod screener;
pub mod sidebar;
pub mod symbol_search;
pub mod symbols;
pub mod templates_gallery;
pub mod templates_menu;
pub mod topbar;

#[derive(thiserror::Error, Debug, Clone)]
pub enum DashboardError {
    #[error("Fetch error: {0}")]
    Fetch(String, Option<uuid::Uuid>),
    #[error("Pane set error: {0}")]
    PaneSet(String),
    #[error("Unknown error: {0}")]
    Unknown(String),
}
