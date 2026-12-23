mod catalog;
mod installed;
pub mod pine;

use super::KlineChart;
use data::chart::kline::IndicatorId;
use data::chart::kline::KlineStudy;
use data::chart::kline::indicators::manifest::{self, Message as CatalogMessage};
use iced::Element;

#[derive(Debug, Clone)]
pub enum Message {
    OpenCatalog,
    Back,
    CatalogSearchChanged(String),
    ToggleCatalogEntry(IndicatorId),
    Catalog(CatalogMessage),
    SearchChanged(String),
    /// Fold / unfold a category of the list.
    ToggleCategory(&'static str),
    /// Click on an indicator: put it on the chart, or take it off when it is there (the newest
    /// copy when there are several).
    ToggleIndicator(IndicatorId),
    /// "+" on an indicator already on the chart: another copy with its own settings (two EMAs).
    AddAnotherIndicator(IndicatorId),
    /// An indicator already on the chart: open its settings (the first of them).
    OpenIndicatorSettings(IndicatorId),
    ToggleStudy(KlineStudy),
    /// Star / unstar an indicator (the Favorites list at the top).
    ToggleFavorite(IndicatorId),
    /// Open the "Import Pine Script" page (paste box).
    OpenPineImport,
    PineEdit(iced::widget::text_editor::Action),
    /// Check, save and add the Pine Script to the chart.
    ImportPine,
    /// Pine Editor: a new script, open a saved one, save into the program.
    PineNew,
    PineOpen(pine::SavedScript),
    PineSave,
    /// Delete the opened script: asks first, then deletes it, or keeps it.
    PineAskDelete,
    PineDelete,
    PineKeep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Installed,
    Catalog,
    PineImport,
}

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    page: Page,
    installed: installed::ViewState,
    catalog: catalog::ViewState,
    pine: pine::Draft,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub fn new() -> Self {
        Self {
            page: Page::Installed,
            installed: installed::ViewState::default(),
            catalog: catalog::ViewState::default(),
            pine: pine::Draft::default(),
        }
    }

    pub(super) fn open_catalog(&mut self) {
        self.page = Page::Catalog;
    }

    pub(super) fn open_pine_import(&mut self) {
        self.page = Page::PineImport;
    }

    pub(super) fn is_pine(&self) -> bool {
        self.page == Page::PineImport
    }

    pub(super) fn edit_pine(&mut self, action: iced::widget::text_editor::Action) {
        self.pine.perform(action);
    }

    /// Save the script and return its id (the editor stays open, as TradingView's).
    pub(super) fn import_pine(&mut self) -> Option<(IndicatorId, bool)> {
        self.pine.save()
    }

    pub(super) fn pine_new(&mut self) {
        self.page = Page::PineImport;
        self.pine.new_script();
    }

    pub(super) fn pine_open(&mut self, script: &pine::SavedScript) {
        self.page = Page::PineImport;
        self.pine.open(script);
    }

    pub(super) fn pine_save(&mut self) -> Option<(IndicatorId, bool)> {
        self.pine.save()
    }

    pub(super) fn pine_ask_delete(&mut self, ask: bool) {
        self.pine.ask_delete(ask);
    }

    pub(super) fn pine_delete(&mut self) {
        if let Some(id) = self.pine.delete() {
            installed::forget_favorite(&id);
        }
    }

    pub(super) fn go_back(&mut self) -> bool {
        if self.page != Page::Installed {
            self.page = Page::Installed;
            return true;
        }
        false
    }

    pub(super) fn set_catalog_query(&mut self, query: String) {
        self.catalog.set_search(query);
    }

    pub(super) fn toggle_catalog_entry(&mut self, id: IndicatorId) {
        self.catalog.toggle_details(id);
    }

    pub(super) fn title(&self) -> &'static str {
        match self.page {
            Page::Installed => "Indicators & studies",
            Page::Catalog => "Browse indicators",
            Page::PineImport => "Pine Editor",
        }
    }

    pub(super) fn toggle_category(&mut self, category: &'static str) {
        self.installed.toggle_category(category);
    }

    pub(super) fn toggle_favorite(&mut self, id: &IndicatorId) {
        installed::toggle_favorite(id);
    }

    pub(super) fn set_search_query(&mut self, query: String) {
        self.installed.set_search(query);
    }

    pub fn search_box_id(&self) -> iced::widget::Id {
        self.installed.search_box_id()
    }

    pub(super) fn view<'a>(
        &'a self,
        chart: &'a KlineChart,
        catalog: &'a manifest::State,
    ) -> Element<'a, Message> {
        let body = match self.page {
            Page::Installed => self.installed.view(chart),
            Page::Catalog => self.catalog.view(catalog),
            Page::PineImport => self.pine.view(),
        };

        let notice = (self.page == Page::Catalog && catalog.restart_pending()).then(|| {
            crate::widget::banner(
                "Restart required.\nChanges will take effect after restart.",
                crate::widget::BannerKind::Warning,
            )
        });

        crate::widget::inspector::panel_page(body, notice)
    }
}
