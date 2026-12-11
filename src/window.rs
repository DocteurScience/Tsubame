//! Fenêtre principale : barre latérale, colonnes de cartes et discussion.
//!
//! Disposition (voir `docs/design.md`, « Paliers d'adaptation ») :
//!
//! - `AdwOverlaySplitView` : barre latérale | contenu ;
//! - contenu : `AdwNavigationView`, dont la page racine porte les pages
//!   (`AdwViewStack`) et la barre du bas, et dans laquelle s'empile la
//!   discussion aux paliers étroits ;
//! - page Accueil : `ColumnsView`, les colonnes ouvertes puis le volet de
//!   discussion.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};

use std::sync::Arc;

use crate::api;
use crate::auth::{self, Session};
use crate::column::{Column, ColumnKind, FeedId};
use crate::columns::{ColumnsView, Layout};
use crate::compose;
use crate::data::{self, Post};
use crate::explore::ExplorePage;
use crate::feed_page::{FeedPage, ListsPage};
use crate::interactions::{self, Change, Interaction};
use crate::login::LoginPage;
use crate::messages::MessagesPage;
use crate::moderation;
use crate::preferences;
use crate::profile::{self, ProfilePage};
use crate::report;
use crate::runtime::runtime;
use crate::thread::ThreadView;

/// Sous cette largeur, une seule colonne et la discussion en page empilée :
/// la barre latérale, une colonne de 380 px et le volet ne tiennent plus.
const NARROW_BREAKPOINT: &str = "max-width: 1120sp";
/// Sous cette largeur, plus de barre latérale : barre de navigation en bas. La barre latérale
/// (200 px au moins) et une colonne (environ 320 px, davantage avec une grande police) ne
/// tiennent plus côte à côte.
const COMPACT_BREAKPOINT: &str = "max-width: 640sp";

/// Pages hors colonnes, dans la section « Ailleurs » de la barre latérale.
struct OtherPage {
    name: &'static str,
    icon: &'static str,
    title: String,
    badge: Option<u32>,
}

fn other_pages() -> Vec<OtherPage> {
    let page = |name, icon, title: String, badge| OtherPage {
        name,
        icon,
        title,
        badge,
    };
    vec![
        page(
            "explore",
            "system-search-symbolic",
            gettext("Explorer"),
            None,
        ),
        page(
            "messages",
            "mail-unread-symbolic",
            gettext("Messages"),
            None,
        ),
        page(
            "feeds",
            "application-rss+xml-symbolic",
            gettext("Flux"),
            None,
        ),
        page(
            "bookmarks",
            "user-bookmarks-symbolic",
            gettext("Signets"),
            None,
        ),
        page(
            "lists",
            "view-list-bullet-symbolic",
            gettext("Listes"),
            None,
        ),
        page(
            "profile",
            "avatar-default-symbolic",
            gettext("Profil"),
            None,
        ),
    ]
}

/// Colonne à charger : une colonne de l'accueil, ou celle de l'onglet
/// Notifications du palier compact.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Home(ColumnKind),
    CompactNotifications,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarItem {
    Column(ColumnKind),
    AddColumn,
    Page(&'static str),
}

fn sidebar_row(icon: &str, title: &str, badge: Option<u32>) -> gtk::ListBoxRow {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    content.append(&crate::card::decorative_icon(icon));
    content.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    let row = gtk::ListBoxRow::builder().child(&content).build();
    if let Some(count) = badge {
        content.append(
            &gtk::Label::builder()
                .label(count.to_string())
                .css_classes(["sidebar-badge"])
                .valign(gtk::Align::Center)
                .build(),
        );
        row.update_property(&[gtk::accessible::Property::Label(&format!(
            "{}, {}",
            title,
            gettextrs::ngettext("{} nouveau", "{} nouveaux", count)
                .replace("{}", &count.to_string())
        ))]);
    }
    row
}

fn section_header(title: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .margin_top(12)
        .margin_bottom(4)
        .margin_start(12)
        .css_classes(["caption-heading", "dim-label"])
        .build()
}

fn placeholder_page(icon: &str, title: &str) -> adw::ToolbarView {
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(
        &adw::StatusPage::builder()
            .icon_name(icon)
            .title(title)
            .description(gettext("Cette page n'est pas encore écrite."))
            .build(),
    ));
    view
}

fn add_column_button(menu: &gio::Menu, classes: &[&str]) -> gtk::MenuButton {
    gtk::MenuButton::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label(gettext("Ajouter une colonne"))
                .build(),
        )
        .menu_model(menu)
        .css_classes(classes.to_vec())
        .build()
}

struct State {
    stack: adw::ViewStack,
    outer_split: adw::OverlaySplitView,
    nav: adw::NavigationView,
    thread_page: adw::NavigationPage,
    sidebar_list: gtk::ListBox,
    sidebar_items: RefCell<Vec<SidebarItem>>,
    /// Vrai pendant que le code change lui-même la sélection de la barre
    /// latérale, pour ne pas la traiter comme un choix de l'utilisateur.
    syncing: Cell<bool>,
    columns_view: ColumnsView,
    columns: RefCell<Vec<Column>>,
    /// Indice de la dernière colonne montrée.
    current: Cell<usize>,
    no_columns: adw::ToolbarView,
    no_columns_header: adw::HeaderBar,
    columns_menu: gio::Menu,
    add_menu: gio::Menu,
    add_button: gtk::MenuButton,
    pages: Vec<OtherPage>,
    pane: ThreadView,
    stacked: ThreadView,
    /// Colonne de la page Notifications de la barre du bas (palier compact).
    compact_notifications: Column,
    /// Colonnes ouvertes et leur ordre, position du volet : retrouvés au
    /// lancement suivant.
    settings: gio::Settings,
    /// Vérification périodique des notifications, pendant la connexion.
    poll: RefCell<Option<glib::SourceId>>,
    window: glib::WeakRef<adw::ApplicationWindow>,
    compact: adw::Breakpoint,
    /// Indices des colonnes affichées par `ColumnsView`.
    visible_columns: RefCell<std::ops::Range<usize>>,
    root_stack: gtk::Stack,
    toasts: adw::ToastOverlay,
    /// Page « Profil » : mon profil, ou une invitation à se connecter.
    my_profile_bin: adw::Bin,
    my_profile: RefCell<Option<Rc<ProfilePage>>>,
    messages_bin: adw::Bin,
    bookmarks_bin: adw::Bin,
    lists_bin: adw::Bin,
    feeds_bin: adw::Bin,
    /// Signets et Listes, gardés en vie avec leur page.
    other_pages: RefCell<Vec<Rc<dyn std::any::Any>>>,
    messages: RefCell<Option<Rc<MessagesPage>>>,
    messages_page: adw::ViewStackPage,
    /// Messages non lus (pastilles de « Messages »).
    messages_unread: Cell<u32>,
    /// Fils épinglés du compte, proposés en colonnes.
    pinned: RefCell<Vec<ColumnKind>>,
    explore_bin: adw::Bin,
    explore: RefCell<Option<Rc<ExplorePage>>>,
    login: Rc<LoginPage>,
    sidebar_title: adw::WindowTitle,
    /// Compte connecté ; `None` avec les posts de démonstration.
    session: RefCell<Option<Arc<Session>>>,
    /// Notifications pas encore vues (pastilles de la barre latérale et de
    /// l'onglet Notifications).
    unread: Cell<u32>,
    notifications_page: adw::ViewStackPage,
    /// Post affiché dans la discussion, pour ignorer des réponses arrivées
    /// trop tard.
    shown_uri: RefCell<Option<String>>,
    logout_action: gio::SimpleAction,
    /// Section « comptes » du menu principal, et les comptes qu'elle liste.
    accounts_menu: gio::Menu,
    known_accounts: RefCell<Vec<auth::Account>>,
    other_sessions: RefCell<Vec<Arc<Session>>>,
}

impl State {
    fn is_open(&self, kind: ColumnKind) -> bool {
        self.columns.borrow().iter().any(|c| c.kind == kind)
    }

    fn column_index(&self, kind: ColumnKind) -> Option<usize> {
        self.columns.borrow().iter().position(|c| c.kind == kind)
    }

    /// Nombre de colonnes qu'on peut déplacer : toutes sauf Notifications, toujours ouverte et
    /// toujours la dernière, à droite.
    fn movable_count(&self) -> usize {
        self.columns
            .borrow()
            .iter()
            .filter(|c| c.kind != ColumnKind::Notifications)
            .count()
    }

    /// Un palier étroit ou compact s'applique-t-il ?
    fn narrow(&self) -> bool {
        self.window
            .upgrade()
            .is_some_and(|w| w.current_breakpoint().is_some())
    }

    fn compact(&self) -> bool {
        self.window
            .upgrade()
            .and_then(|w| w.current_breakpoint())
            .is_some_and(|b| b == self.compact)
    }

    /// Disposition à appliquer : colonne unique aux paliers étroits, sinon
    /// la position du volet choisie par l'utilisateur.
    fn layout(&self) -> Layout {
        if self.narrow() {
            return Layout::Single;
        }
        match self.settings.string("pane-position").as_str() {
            "below" => Layout::Below,
            "hidden" => Layout::Hidden,
            _ => Layout::Right,
        }
    }

    fn pane_hidden(&self) -> bool {
        matches!(self.layout(), Layout::Single | Layout::Hidden)
    }

    /// Appelé quand un palier s'applique ou se retire, et quand la position
    /// du volet change.
    fn update_layout(&self) {
        let layout = self.layout();
        let narrow = layout == Layout::Single;
        self.columns_view.set_layout(layout);
        self.pane
            .root
            .set_visible(matches!(layout, Layout::Right | Layout::Below));
        self.pane.set_window_controls(layout == Layout::Right);
        self.pane.set_selector_visible(!narrow);
        self.stacked.set_selector_visible(!narrow);
        for column in self.columns.borrow().iter() {
            column.set_alone(narrow);
        }
        if let Some(messages) = self.messages.borrow().as_ref() {
            messages.root.set_collapsed(narrow);
        }
        self.update_window_controls();
        // Cibles tactiles agrandies en palier compact (voir style.css), sur
        // la fenêtre entière : boîtes de dialogue comprises.
        if let Some(window) = self.window.upgrade() {
            if self.compact() {
                window.add_css_class("compact");
            } else {
                window.remove_css_class("compact");
            }
        }
        if !self.pane_hidden() {
            // Le volet reprend la discussion : retirer la page empilée.
            self.nav.pop_to_tag("main");
        }
    }

    /// Les boutons de la fenêtre vont dans l'en-tête le plus à droite, en
    /// haut : le volet s'il est à droite, sinon la dernière colonne affichée.
    fn update_window_controls(&self) {
        let layout = self.layout();
        let last = self.visible_columns.borrow().end.checked_sub(1);
        for (index, column) in self.columns.borrow().iter().enumerate() {
            column.set_window_controls(match layout {
                Layout::Single => true,
                Layout::Right => false,
                Layout::Below | Layout::Hidden => Some(index) == last,
            });
        }
        self.no_columns_header
            .set_show_end_title_buttons(layout != Layout::Right);
    }

    fn connect_column(self: &Rc<Self>, column: &Column, target: Target) {
        let state = Rc::downgrade(self);
        column.connect_refresh(move || {
            if let Some(state) = state.upgrade() {
                state.load(target, false);
            }
        });
        let state = Rc::downgrade(self);
        column.connect_end_reached(move || {
            if let Some(state) = state.upgrade() {
                state.load(target, true);
            }
        });
        let state = Rc::downgrade(self);
        column.connect_post_selected(move |list, post| {
            if let Some(state) = state.upgrade() {
                state.post_selected(list, post);
            }
        });
        let state = Rc::downgrade(self);
        column.list.connect_row_activated(move |_, _| {
            if let Some(state) = state.upgrade() {
                state.post_activated();
            }
        });
    }

    fn open_column(self: &Rc<Self>, kind: ColumnKind) {
        if !self.is_open(kind) {
            let column = Column::new(kind, &self.columns_menu);
            column.set_alone(self.layout() == Layout::Single);
            self.connect_column(&column, Target::Home(kind));
            if self.columns.borrow().is_empty() {
                self.columns_view.remove_column(&self.no_columns);
            }
            self.columns_view.append_column(&column.root);
            self.columns.borrow_mut().push(column);
            // Une nouvelle colonne se place avant Notifications, qui reste à droite.
            let last = self.columns.borrow().len() - 1;
            if kind != ColumnKind::Notifications
                && let Some(notifications) = self.column_index(ColumnKind::Notifications)
            {
                let column = self.columns.borrow_mut().remove(last);
                self.columns.borrow_mut().insert(notifications, column);
                self.columns_view.move_column(last, notifications);
            }
            self.columns_changed();
            self.load(Target::Home(kind), false);
        }
        self.show_column(kind);
    }

    fn close_column(self: &Rc<Self>, kind: ColumnKind) {
        // Notifications ne se ferme pas.
        if kind == ColumnKind::Notifications {
            return;
        }
        let Some(index) = self.column_index(kind) else {
            return;
        };
        let column = self.columns.borrow_mut().remove(index);
        self.columns_view.remove_column(&column.root);
        if self.columns.borrow().is_empty() {
            self.columns_view.append_column(&self.no_columns);
        }
        let len = self.columns.borrow().len();
        self.current
            .set(self.current.get().min(len.saturating_sub(1)));
        self.columns_view.reveal(self.current.get());
        self.columns_changed();
    }

    fn show_column(&self, kind: ColumnKind) {
        let Some(index) = self.column_index(kind) else {
            return;
        };
        self.current.set(index);
        self.stack.set_visible_child_name("home");
        self.columns_view.reveal(index);
        self.sync_sidebar();
        if let Some(column) = self.columns.borrow().get(index) {
            column.focus();
        }
    }

    /// Déplace une colonne à l'indice `to`. Elle reste la colonne courante.
    fn move_column_to(self: &Rc<Self>, kind: ColumnKind, to: usize) {
        if kind == ColumnKind::Notifications {
            return;
        }
        let Some(from) = self.column_index(kind) else {
            return;
        };
        let to = to.min(self.movable_count().saturating_sub(1));
        if from == to {
            return;
        }
        {
            let mut columns = self.columns.borrow_mut();
            let column = columns.remove(from);
            columns.insert(to, column);
        }
        self.columns_view.move_column(from, to);
        self.columns_changed();
        self.show_column(kind);
    }

    /// Déplace une colonne d'un cran vers la gauche (-1) ou la droite (+1).
    fn move_column(self: &Rc<Self>, kind: ColumnKind, delta: isize) {
        if let Some(from) = self.column_index(kind) {
            let to = from as isize + delta;
            if to >= 0 {
                self.move_column_to(kind, to as usize);
            }
        }
    }

    fn current_kind(&self) -> Option<ColumnKind> {
        self.columns
            .borrow()
            .get(self.current.get())
            .map(|c| c.kind)
    }

    /// Colonnes que « Ajouter une colonne » propose : les colonnes de base,
    /// puis les fils épinglés du compte, ou le fil fictif en démonstration.
    fn available_kinds(&self) -> Vec<ColumnKind> {
        let mut kinds = ColumnKind::BUILTIN.to_vec();
        if self.session.borrow().is_some() {
            kinds.extend(self.pinned.borrow().iter().copied());
        } else {
            kinds.push(ColumnKind::DEMO);
        }
        kinds
    }

    /// Fils épinglés du compte : proposés en colonnes, et nommés dans les
    /// colonnes déjà ouvertes.
    fn load_pinned_feeds(self: &Rc<Self>) {
        self.pinned.borrow_mut().clear();
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let task = runtime().spawn(api::pinned_feeds(session));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(state) = weak.upgrade() else { return };
            match task.await {
                Ok(Ok(feeds)) => {
                    let kinds = feeds
                        .iter()
                        // Discover a déjà sa colonne.
                        .filter(|feed| feed.uri != api::DISCOVER_FEED)
                        .map(|feed| {
                            let id = FeedId::intern(&feed.uri);
                            id.set_name(&feed.name);
                            ColumnKind::Custom(id)
                        })
                        .collect();
                    state.pinned.replace(kinds);
                    for column in state.columns.borrow().iter() {
                        column.refresh_title();
                    }
                    state.columns_changed();
                }
                Ok(Err(error)) if error.expired => state.session_expired(&error.message),
                Ok(Err(error)) => {
                    glib::g_debug!("tsubame", "fils épinglés : {}", error.message);
                }
                Err(_) => {}
            }
        });
    }

    fn save_columns(&self) {
        let ids: Vec<String> = self.columns.borrow().iter().map(|c| c.kind.id()).collect();
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        if let Err(error) = self.settings.set_strv("columns", ids) {
            glib::g_warning!("tsubame", "Colonnes non enregistrées : {error}");
        }
    }

    /// Passe à l'application, avec le compte connecté ou sans (posts de
    /// démonstration).
    fn enter(self: &Rc<Self>, session: Option<Arc<Session>>) {
        self.sidebar_title.set_subtitle(
            &session
                .as_ref()
                .map(|s| format!("@{}", s.account.handle))
                .unwrap_or_default(),
        );
        self.logout_action.set_enabled(session.is_some());
        if let Some(session) = &session {
            let _ = self
                .settings
                .set_string("current-account", &session.account.did);
        }
        interactions::set_me(session.as_ref().map(|s| s.account.did.clone()));
        self.session.replace(session);
        self.clear_thread();
        self.load_all();
        self.load_pinned_feeds();
        self.load_moderation();
        self.start_polling();
        self.columns_changed();
        self.update_my_profile();
        self.update_explore();
        self.update_messages();
        self.update_bookmarks_and_lists();
        self.root_stack.set_visible_child_name("main");
        if let Some(column) = self.columns.borrow().get(self.current.get()) {
            column.focus();
        }
        self.refresh_accounts();
    }

    /// Section « comptes » du menu principal : passer à un autre compte
    /// gardé dans le trousseau, en ajouter un.
    fn refresh_accounts(self: &Rc<Self>) {
        let current = self
            .session
            .borrow()
            .as_ref()
            .map(|s| s.account.did.clone());
        // Sessions des autres comptes, gardées d'un appel à l'autre pour ne
        // pas restaurer leurs jetons à chaque fois.
        let cached: Vec<Arc<Session>> = self.other_sessions.borrow().clone();
        let task = runtime().spawn(async move {
            let accounts = auth::stored_accounts().await.unwrap_or_default();
            let mut sessions = Vec::new();
            let mut unread = std::collections::HashMap::new();
            for account in accounts.iter().filter(|a| Some(&a.did) != current.as_ref()) {
                let session = cached
                    .iter()
                    .find(|s| s.account.did == account.did)
                    .cloned()
                    .unwrap_or_else(|| auth::session_for(account.clone()));
                // Non lues d'un compte inactif ; sans réponse, rien.
                if let Ok(count) = Box::pin(api::unread_count(session.clone())).await {
                    unread.insert(account.did.clone(), count);
                }
                sessions.push(session);
            }
            (accounts, sessions, unread, current)
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok((accounts, sessions, unread, current)) = task.await else {
                return;
            };
            let Some(state) = weak.upgrade() else { return };
            state.other_sessions.replace(sessions);
            state.accounts_menu.remove_all();
            for account in accounts.iter().filter(|a| Some(&a.did) != current.as_ref()) {
                let label = match unread.get(&account.did).copied().unwrap_or(0) {
                    0 => gettext("Passer à @{}").replace("{}", &account.handle),
                    n => gettextrs::ngettext(
                        "Passer à @{handle} · {n} non lue",
                        "Passer à @{handle} · {n} non lues",
                        n,
                    )
                    .replace("{handle}", &account.handle)
                    .replace("{n}", &n.to_string()),
                };
                let item = gio::MenuItem::new(Some(&label), None);
                item.set_action_and_target_value(
                    Some("win.switch-account"),
                    Some(&account.did.to_variant()),
                );
                state.accounts_menu.append_item(&item);
            }
            state.accounts_menu.append(
                Some(&gettext("Ajouter un compte…")),
                Some("win.add-account"),
            );
            state.known_accounts.replace(accounts);
        });
    }

    /// Passe au compte `did`, gardé dans le trousseau.
    fn switch_account(self: &Rc<Self>, did: &str) {
        let account = self
            .known_accounts
            .borrow()
            .iter()
            .find(|a| a.did == did)
            .cloned();
        if let Some(account) = account {
            self.stop_polling();
            self.enter(Some(auth::session_for(account)));
        }
    }

    /// Écran de connexion pour un compte de plus ; « Retour » revient à
    /// l'application telle qu'elle était.
    fn add_account(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.login.show_add_account(move || {
            if let Some(state) = weak.upgrade() {
                state.root_stack.set_visible_child_name("main");
            }
        });
        self.root_stack.set_visible_child_name("login");
    }

    /// Revient à l'écran de connexion.
    fn leave(self: &Rc<Self>, message: Option<&str>) {
        self.session.replace(None);
        // Ne rien garder du compte à l'écran : les colonnes repassent aux
        // faux posts, cachés derrière l'écran de connexion.
        self.clear_thread();
        moderation::set_preferences(Vec::new());
        interactions::set_me(None);
        self.stop_polling();
        self.load_all();
        self.update_my_profile();
        self.update_explore();
        self.update_messages();
        self.update_bookmarks_and_lists();
        self.pinned.borrow_mut().clear();
        self.columns_changed();
        self.logout_action.set_enabled(false);
        self.sidebar_title.set_subtitle("");
        self.login.show_form(message);
        self.root_stack.set_visible_child_name("login");
    }

    /// Demande confirmation, puis déconnecte le compte.
    fn confirm_logout(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let Some(account) = self
            .session
            .borrow()
            .as_ref()
            .map(|session| session.account.clone())
        else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Se déconnecter ?")),
            Some(
                &gettext("La session de @{} sera retirée de cet ordinateur.")
                    .replace("{}", &account.handle),
            ),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("Annuler")),
            ("logout", &gettext("Se déconnecter")),
        ]);
        dialog.set_response_appearance("logout", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("logout"), move |_, _| {
            let Some(state) = weak.upgrade() else { return };
            let account = account.clone();
            let leaving = account.did.clone();
            let task = runtime().spawn(async move { auth::logout(&account).await });
            let weak = Rc::downgrade(&state);
            glib::spawn_future_local(async move {
                let result = task.await;
                let Some(state) = weak.upgrade() else { return };
                let message = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error.message()),
                    Err(_) => Some(gettext("La déconnexion a échoué.")),
                };
                // Un autre compte reste connecté : on passe à lui.
                let others = runtime().spawn(auth::stored_accounts());
                let next = others
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .and_then(|accounts| accounts.into_iter().find(|a| a.did != leaving));
                match (message, next) {
                    (None, Some(next)) => {
                        state.stop_polling();
                        state.enter(Some(auth::session_for(next)));
                    }
                    (message, _) => state.leave(message.as_deref()),
                }
            });
        });
        dialog.present(Some(window));
    }

    /// Au lancement : session gardée dans le trousseau, ou écran de
    /// connexion.
    fn restore_session(self: &Rc<Self>) {
        self.login.show_checking();
        self.root_stack.set_visible_child_name("login");
        let preferred = self.settings.string("current-account").to_string();
        let task = runtime().spawn(auth::stored_session(preferred));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task.await;
            let Some(state) = weak.upgrade() else { return };
            match result {
                Ok(Ok(Some(session))) => state.enter(Some(session)),
                Ok(Ok(None)) => state.leave(None),
                Ok(Err(error)) => {
                    // Sans trousseau, on peut se connecter, mais la session
                    // ne sera pas gardée : le signaler dans le journal.
                    glib::g_warning!("tsubame", "{}", error.message());
                    state.leave(None);
                }
                Err(_) => state.leave(None),
            }
        });
    }

    /// Montre la colonne voisine (Ctrl+Page suivante, Ctrl+Page précédente).
    fn step_column(&self, delta: isize) {
        let kind = {
            let columns = self.columns.borrow();
            let index = self.current.get() as isize + delta;
            let index = index.clamp(0, columns.len() as isize - 1);
            columns.get(index as usize).map(|c| c.kind)
        };
        if let Some(kind) = kind {
            self.show_column(kind);
        }
    }

    fn columns_changed(self: &Rc<Self>) {
        let movable = self.movable_count();
        for (index, column) in self.columns.borrow().iter().enumerate() {
            if column.kind == ColumnKind::Notifications {
                // Ni à gauche ni à droite : elle reste la dernière.
                column.set_position(0, 1);
            } else {
                column.set_position(index, movable);
            }
        }
        self.update_window_controls();
        self.columns_menu.remove_all();
        // Cibles typées : une adresse de fil contient des deux-points.
        let item = |kind: ColumnKind, action: &str| {
            let item = gio::MenuItem::new(Some(&kind.title()), None);
            item.set_action_and_target_value(Some(action), Some(&kind.id().to_variant()));
            item
        };
        for column in self.columns.borrow().iter() {
            self.columns_menu
                .append_item(&item(column.kind, "win.show-column"));
        }
        self.add_menu.remove_all();
        for kind in self.available_kinds() {
            if !self.is_open(kind) {
                self.add_menu.append_item(&item(kind, "win.add-column"));
            }
        }
        let all_open = self.add_menu.n_items() == 0;
        self.add_button.set_sensitive(!all_open);
        self.add_button.set_tooltip_text(
            all_open
                .then(|| gettext("Toutes les colonnes sont ouvertes"))
                .as_deref(),
        );
        self.save_columns();
        self.rebuild_sidebar();
    }

    fn rebuild_sidebar(self: &Rc<Self>) {
        self.syncing.set(true);
        // Le bouton d'ajout est réutilisé : le détacher avant de vider.
        if let Some(row) = self.add_button.parent() {
            row.downcast::<gtk::ListBoxRow>()
                .expect("le bouton d'ajout est dans une rangée")
                .set_child(None::<&gtk::Widget>);
        }
        self.sidebar_list.remove_all();
        let mut items = Vec::new();
        for column in self.columns.borrow().iter() {
            let kind = column.kind;
            let badge = match kind {
                ColumnKind::Notifications => Some(self.unread.get()).filter(|n| *n > 0),
                ColumnKind::Feed(_) | ColumnKind::Custom(_) => None,
            };
            let row = sidebar_row(kind.icon(), &kind.title(), badge);
            if kind != ColumnKind::Notifications {
                self.make_draggable(&row, kind);
            }
            self.sidebar_list.append(&row);
            items.push(SidebarItem::Column(kind));
        }
        self.sidebar_list.append(
            &gtk::ListBoxRow::builder()
                .child(&self.add_button)
                .activatable(false)
                .selectable(false)
                .focusable(false)
                .build(),
        );
        items.push(SidebarItem::AddColumn);
        for page in &self.pages {
            let badge = match page.name {
                "messages" => Some(self.messages_unread.get()).filter(|n| *n > 0),
                _ => page.badge,
            };
            self.sidebar_list
                .append(&sidebar_row(page.icon, &page.title, badge));
            items.push(SidebarItem::Page(page.name));
        }
        *self.sidebar_items.borrow_mut() = items;
        self.sidebar_list.invalidate_headers();
        self.syncing.set(false);
        self.sync_sidebar();
    }

    /// Les rangées des colonnes ouvertes se réordonnent par glisser-déposer.
    /// Pendant le survol, un trait marque l'endroit du dépôt : au-dessus de
    /// la rangée dans sa moitié haute, en dessous dans sa moitié basse.
    fn make_draggable(self: &Rc<Self>, row: &gtk::ListBoxRow, kind: ColumnKind) {
        let source = gtk::DragSource::new();
        source.set_actions(gtk::gdk::DragAction::MOVE);
        source.connect_prepare(move |_, _, _| {
            Some(gtk::gdk::ContentProvider::for_value(&kind.id().to_value()))
        });
        source.connect_drag_begin(|source, _| {
            if let Some(row) = source.widget() {
                source.set_icon(Some(&gtk::WidgetPaintable::new(Some(&row))), 0, 0);
                row.add_css_class("dragged");
            }
        });
        source.connect_drag_end(|source, _, _| {
            if let Some(row) = source.widget() {
                row.remove_css_class("dragged");
            }
        });
        row.add_controller(source);

        let target = gtk::DropTarget::new(glib::Type::STRING, gtk::gdk::DragAction::MOVE);
        // Lire la colonne glissée dès le survol, pour ne rien marquer là où
        // le dépôt ne changerait rien.
        target.set_preload(true);

        let state = Rc::downgrade(self);
        target.connect_motion(move |target, _, y| {
            let Some(row) = target.widget() else {
                return gtk::gdk::DragAction::empty();
            };
            let destination = state
                .upgrade()
                .and_then(|state| state.drop_destination(target.value().as_ref(), kind, &row, y));
            show_drop_marker(&row, destination.map(|(_, _, after)| after));
            match destination {
                Some(_) => gtk::gdk::DragAction::MOVE,
                None => gtk::gdk::DragAction::empty(),
            }
        });
        target.connect_leave(|target| {
            if let Some(row) = target.widget() {
                show_drop_marker(&row, None);
            }
        });

        let state = Rc::downgrade(self);
        target.connect_drop(move |target, value, _, y| {
            let Some(row) = target.widget() else {
                return false;
            };
            show_drop_marker(&row, None);
            let Some(state) = state.upgrade() else {
                return false;
            };
            let Some((dropped, to, _)) = state.drop_destination(Some(value), kind, &row, y) else {
                return false;
            };
            // La barre latérale est reconstruite : attendre la fin du dépôt.
            glib::idle_add_local_once(move || state.move_column_to(dropped, to));
            true
        });
        row.add_controller(target);
    }

    /// Où irait la colonne glissée (`value`) si on la déposait à la hauteur
    /// `y` de la rangée de `kind` : la colonne, son nouvel indice et si le
    /// dépôt se fait après la rangée. `None` quand rien ne changerait.
    fn drop_destination(
        &self,
        value: Option<&glib::Value>,
        kind: ColumnKind,
        row: &gtk::Widget,
        y: f64,
    ) -> Option<(ColumnKind, usize, bool)> {
        let dragged = value
            .and_then(|v| v.get::<String>().ok())
            .and_then(|id| ColumnKind::from_id(&id))?;
        let from = self.column_index(dragged)?;
        let over = self.column_index(kind)?;
        let after = y > f64::from(row.height()) / 2.0;
        let to = drop_index(from, over, after)?;
        // Rien ne passe après Notifications.
        (to < self.movable_count()).then_some((dragged, to, after))
    }

    /// Met la sélection de la barre latérale en accord avec ce qui est
    /// affiché.
    fn sync_sidebar(&self) {
        let wanted = match self.stack.visible_child_name().as_deref() {
            Some("home") => self
                .columns
                .borrow()
                .get(self.current.get())
                .map(|c| SidebarItem::Column(c.kind)),
            Some(name) => self
                .pages
                .iter()
                .find(|p| p.name == name)
                .map(|p| SidebarItem::Page(p.name)),
            None => None,
        };
        let index = wanted.and_then(|w| self.sidebar_items.borrow().iter().position(|i| *i == w));
        let row = index.and_then(|i| self.sidebar_list.row_at_index(i as i32));
        if self.sidebar_list.selected_row() != row {
            self.syncing.set(true);
            self.sidebar_list.select_row(row.as_ref());
            self.syncing.set(false);
        }
    }

    fn sidebar_selected(&self, row: &gtk::ListBoxRow) {
        if self.syncing.get() {
            return;
        }
        // Quand le palier compact masque la barre latérale, GTK y déplace le
        // focus d'une rangée à l'autre, et la sélection suit. Ces changements
        // ne viennent pas de l'utilisateur.
        if self.outer_split.is_collapsed() && !self.outer_split.shows_sidebar() {
            self.sync_sidebar();
            return;
        }
        let item = self
            .sidebar_items
            .borrow()
            .get(row.index() as usize)
            .copied();
        match item {
            Some(SidebarItem::Column(kind)) => self.show_column(kind),
            Some(SidebarItem::Page(name)) => self.stack.set_visible_child_name(name),
            Some(SidebarItem::AddColumn) | None => {}
        }
    }

    fn lists(&self) -> Vec<gtk::ListBox> {
        let mut lists: Vec<_> = self
            .columns
            .borrow()
            .iter()
            .map(|c| c.list.clone())
            .collect();
        lists.push(self.compact_notifications.list.clone());
        lists
    }

    /// Un seul post est sélectionné à la fois, toutes colonnes confondues.
    fn post_selected(self: &Rc<Self>, list: &gtk::ListBox, post: Option<Post>) {
        let Some(post) = post else {
            return;
        };
        for other in self.lists() {
            if &other != list {
                other.unselect_all();
            }
        }
        if self.is_notifications_list(list) {
            self.mark_notifications_seen();
        }
        self.show_post(post);
    }

    /// Affiche un post dans la discussion (volet et page empilée), puis charge ses réponses.
    fn show_post(self: &Rc<Self>, post: Post) {
        self.pane.show(Some(&post));
        self.stacked.show(Some(&post));
        self.shown_uri.replace(post.uri.clone());

        if let Some(uri) = post.uri {
            self.load_replies(uri);
        }
    }

    /// Charge les réponses du post affiché dans la discussion.
    fn load_replies(self: &Rc<Self>, uri: String) {
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let task = runtime().spawn(api::thread(session, uri.clone()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task.await;
            let Some(state) = weak.upgrade() else { return };
            if state.shown_uri.borrow().as_deref() != Some(uri.as_str()) {
                return;
            }
            let result = result.unwrap_or_else(|_| {
                Err(api::ApiError::new(gettext(
                    "Les réponses n'ont pas pu être chargées.",
                )))
            });
            if let Err(error) = &result
                && error.expired
            {
                state.session_expired(&error.message);
                return;
            }
            for view in [&state.pane, &state.stacked] {
                view.set_thread(&result);
            }
        });
    }

    /// Ouvre la boîte de rédaction : nouveau post, ou réponse au post de clé
    /// `reply_key`.
    /// Boîte de rédaction : nouveau post, réponse au post `reply_key` ou
    /// citation du post `quote_key`.
    fn compose(self: &Rc<Self>, reply_key: Option<&str>, quote_key: Option<&str>) {
        let find = |key: Option<&str>| match key {
            Some(key) => interactions::find(key).map(|entry| Some(entry.post())),
            None => Some(None),
        };
        let (Some(reply_to), Some(quote)) = (find(reply_key), find(quote_key)) else {
            return;
        };
        let weak = Rc::downgrade(self);
        compose::present(
            &self.root_stack,
            &self.toasts,
            self.session.borrow().clone(),
            reply_to,
            quote,
            move |parent_uri| {
                // Une réponse au post affiché : recharger ses réponses.
                let Some(state) = weak.upgrade() else { return };
                if let Some(uri) = parent_uri
                    && state.shown_uri.borrow().as_deref() == Some(uri.as_str())
                {
                    state.load_replies(uri);
                }
            },
        );
    }

    /// Ce qu'une page de profil reçoit de la fenêtre.
    fn profile_host(self: &Rc<Self>) -> profile::Host {
        let session = self.session.borrow().clone();
        let me = session.as_ref().map(|s| s.account.did.clone());
        let weak = Rc::downgrade(self);
        let open_post = Rc::new(move |post: Post| {
            if let Some(state) = weak.upgrade() {
                state.open_post_page(post);
            }
        });
        let weak = Rc::downgrade(self);
        let expired = Rc::new(move |message: String| {
            if let Some(state) = weak.upgrade() {
                state.session_expired(&message);
            }
        });
        let nav = self.nav.downgrade();
        let push = Rc::new(move |page: adw::NavigationPage| {
            if let Some(nav) = nav.upgrade() {
                nav.push(&page);
            }
        });
        profile::Host {
            session,
            me,
            toasts: self.toasts.clone(),
            open_post,
            expired,
            push,
        }
    }

    /// Empile le profil de `actor` (DID ou identifiant).
    /// Posts d'un mot-dièse (recherche « #mot »), en page empilée.
    fn open_tag(self: &Rc<Self>, tag: &str) {
        let title = format!("#{tag}");
        let page = crate::feed_page::FeedPage::new(
            &title,
            api::Source::Search(title.clone()),
            crate::explore::demo_search_posts(&title),
            self.profile_host(),
        );
        let page = page.navigation_page(&title);
        (self.profile_host().push)(page);
    }

    fn open_profile(self: &Rc<Self>, actor: &str) {
        let page = ProfilePage::new(actor, self.profile_host());
        self.nav.push(&page.navigation_page());
    }

    /// Empile la discussion d'un post (ouvert depuis un profil) et charge
    /// ses réponses.
    fn open_post_uri(self: &Rc<Self>, uri: &str) {
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let task = runtime().spawn(api::post(session, uri.to_owned()));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task
                .await
                .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Chargement interrompu."))));
            let Some(state) = weak.upgrade() else { return };
            match result {
                Ok(post) => state.open_post_page(post),
                Err(error) => state.toasts.add_toast(adw::Toast::new(&error.message)),
            }
        });
    }

    fn open_post_page(self: &Rc<Self>, post: Post) {
        let view = Rc::new(ThreadView::new());
        view.set_selector_visible(false);
        // Une réponse ouverte depuis cette page s'empile par-dessus.
        let weak = Rc::downgrade(self);
        view.connect_reply_activated(move |reply| {
            if let Some(state) = weak.upgrade() {
                state.open_post_page(reply);
            }
        });
        view.show(Some(&post));
        let page = adw::NavigationPage::builder()
            .title(gettext("Discussion"))
            .child(&view.root)
            .build();
        let keep = view.clone();
        page.connect_destroy(move |_| {
            let _ = &keep;
        });
        self.nav.push(&page);
        let (Some(uri), Some(session)) = (post.uri, self.session.borrow().clone()) else {
            return;
        };
        let task = runtime().spawn(api::thread(session, uri));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task.await.unwrap_or_else(|_| {
                Err(api::ApiError::new(gettext(
                    "Les réponses n'ont pas pu être chargées.",
                )))
            });
            if let Err(error) = &result
                && error.expired
            {
                if let Some(state) = weak.upgrade() {
                    state.session_expired(&error.message);
                }
                return;
            }
            view.set_thread(&result);
        });
    }

    /// Préférences (modération). Chaque changement refiltre les fils.
    fn show_preferences(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        preferences::present(&self.root_stack, self.session.borrow().clone(), move || {
            if let Some(state) = weak.upgrade() {
                state.load_all();
            }
        });
    }

    /// Préférences de modération du compte, appliquées aux fils.
    fn load_moderation(self: &Rc<Self>) {
        moderation::set_preferences(Vec::new());
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let task = runtime().spawn(moderation::preferences(session));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            if let Ok(Ok(preferences)) = task.await
                && let Some(state) = weak.upgrade()
            {
                // Étiquettes des services choisis, avant de recharger.
                let session = state.session.borrow().clone();
                if let Some(session) = session {
                    let labelers = moderation::labelers(&preferences);
                    let lang = moderation::interface_language();
                    let task = runtime().spawn(async move {
                        moderation::configure_labelers(session.clone(), labelers.clone()).await;
                        moderation::labeler_details(session, labelers, lang).await
                    });
                    if let Ok(Ok(details)) = task.await {
                        moderation::set_labeler_names(
                            details
                                .iter()
                                .map(|(did, name, _)| (did.clone(), name.clone()))
                                .collect(),
                        );
                        moderation::set_definitions(
                            details.into_iter().flat_map(|(_, _, defs)| defs).collect(),
                        );
                    }
                }
                moderation::set_preferences(preferences);
                state.load_all();
            }
        });
    }

    /// Copie le lien web du post dans le presse-papiers.
    fn copy_link(self: &Rc<Self>, key: &str) {
        let link = interactions::find(key)
            .map(|entry| entry.post())
            .and_then(|post| {
                let uri = post.uri?;
                let rkey = uri.rsplit('/').next()?.to_owned();
                Some(format!(
                    "https://bsky.app/profile/{}/post/{rkey}",
                    post.handle
                ))
            });
        let message = match (link, self.window.upgrade()) {
            (Some(link), Some(window)) => {
                window.clipboard().set_text(&link);
                gettext("Lien copié.")
            }
            _ => gettext("Ce post n'a pas de lien."),
        };
        self.toasts.add_toast(adw::Toast::new(&message));
    }

    /// Masque un compte : ses posts n'apparaissent plus dans les fils.
    fn mute_author(self: &Rc<Self>, handle: &str) {
        let Some(session) = self.session.borrow().clone() else {
            self.toasts.add_toast(adw::Toast::new(&gettext(
                "Mode démonstration : rien n'est enregistré.",
            )));
            return;
        };
        let task = runtime().spawn(moderation::mute(session, handle.to_owned(), true));
        let handle = handle.to_owned();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task
                .await
                .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Requête interrompue."))));
            let Some(state) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    state.toasts.add_toast(adw::Toast::new(
                        &gettext("@{} est masqué.").replace("{}", &handle),
                    ));
                    state.load_all();
                }
                Err(error) if error.expired => state.session_expired(&error.message),
                Err(error) => state.toasts.add_toast(adw::Toast::new(&error.message)),
            }
        });
    }

    /// Comptes qui ont aimé le post `key`.
    fn show_likers(self: &Rc<Self>, key: &str) {
        self.show_people(key, api::People::Likers);
    }

    fn show_reposters(self: &Rc<Self>, key: &str) {
        self.show_people(key, api::People::Reposters);
    }

    fn show_people(self: &Rc<Self>, key: &str, people: fn(String) -> api::People) {
        let Some(post) = interactions::find(key).map(|entry| entry.post()) else {
            return;
        };
        let subtitle = gettext("Post de {}").replace("{}", &post.name);
        let host = self.profile_host();
        let page =
            crate::feed_page::people_page(people(post.uri.unwrap_or_default()), &subtitle, &host);
        (host.push)(page);
    }

    /// Supprimer un de mes posts, après confirmation.
    fn confirm_delete(self: &Rc<Self>, key: &str) {
        let (Some(window), Some(post)) = (
            self.window.upgrade(),
            interactions::find(key).map(|entry| entry.post()),
        ) else {
            return;
        };
        let Some(uri) = post.uri.clone() else { return };
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Supprimer ce post ?")),
            Some(&gettext(
                "Il sera retiré de Bluesky, avec ses j'aime et ses reposts. Cette action est définitive.",
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("Annuler")),
            ("delete", &gettext("Supprimer")),
        ]);
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        dialog.connect_response(Some("delete"), move |_, _| {
            let Some(state) = weak.upgrade() else { return };
            let Some(session) = state.session.borrow().clone() else {
                return;
            };
            let task = runtime().spawn(api::delete(session, uri.clone()));
            let (weak, uri) = (Rc::downgrade(&state), uri.clone());
            glib::spawn_future_local(async move {
                let result = task
                    .await
                    .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Requête interrompue."))));
                let Some(state) = weak.upgrade() else { return };
                match result {
                    Ok(()) => {
                        state
                            .toasts
                            .add_toast(adw::Toast::new(&gettext("Post supprimé.")));
                        if state.shown_uri.borrow().as_deref() == Some(uri.as_str()) {
                            state.clear_thread();
                        }
                        state.load_all();
                        state.update_my_profile();
                    }
                    Err(error) if error.expired => state.session_expired(&error.message),
                    Err(error) => state.toasts.add_toast(adw::Toast::new(&error.message)),
                }
            });
        });
        dialog.present(Some(&window));
    }

    /// Épingler un de mes posts en haut de mon profil, ou l'en retirer.
    /// Ouvre la traduction du texte du post dans le navigateur, vers la
    /// langue de l'interface.
    fn translate(self: &Rc<Self>, key: &str) {
        let Some(post) = interactions::find(key).map(|entry| entry.post()) else {
            return;
        };
        let uri = translation_uri(&post.text, &moderation::interface_language());
        let window = self.toasts.root().and_downcast::<gtk::Window>();
        let toasts = self.toasts.clone();
        gtk::UriLauncher::new(&uri).launch(
            window.as_ref(),
            gio::Cancellable::NONE,
            move |result| {
                if result.is_err() {
                    toasts.add_toast(adw::Toast::new(&gettext(
                        "Le navigateur n'a pas pu être ouvert.",
                    )));
                }
            },
        );
    }

    /// Partager un post dans une conversation.
    fn send_post(self: &Rc<Self>, key: &str) {
        let Some(post) = interactions::find(key).map(|entry| entry.post()) else {
            return;
        };
        let (Some(uri), Some(cid)) = (post.uri.clone(), post.cid.clone()) else {
            return;
        };
        if let Some(page) = self.messages.borrow().as_ref() {
            page.share_post(&self.toasts, &uri, &cid);
        }
    }

    fn toggle_pin(self: &Rc<Self>, key: &str) {
        let Some(post) = interactions::find(key).map(|entry| entry.post()) else {
            return;
        };
        let (Some(session), Some(uri), Some(cid)) = (
            self.session.borrow().clone(),
            post.uri.clone(),
            post.cid.clone(),
        ) else {
            return;
        };
        let pin = !post.pinned;
        let task = runtime().spawn(crate::edit_profile::set_pinned(
            session,
            pin.then_some((uri, cid)),
        ));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task
                .await
                .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Requête interrompue."))));
            let Some(state) = weak.upgrade() else { return };
            match result {
                Ok(()) => {
                    state.toasts.add_toast(adw::Toast::new(&if pin {
                        gettext("Post épinglé sur votre profil.")
                    } else {
                        gettext("Post retiré du haut de votre profil.")
                    }));
                    state.load_all();
                    state.update_my_profile();
                }
                Err(error) if error.expired => state.session_expired(&error.message),
                Err(error) => state.toasts.add_toast(adw::Toast::new(&error.message)),
            }
        });
    }

    /// Signaler le post `key` (clé des interactions).
    fn report_post(self: &Rc<Self>, key: &str) {
        let post = interactions::find(key).map(|entry| entry.post());
        let subject = match post {
            Some(crate::data::Post {
                uri: Some(uri),
                cid: Some(cid),
                ..
            }) => report::Subject::Post { uri, cid },
            // Faux post : rien n'est envoyé, mais la boîte s'ouvre.
            _ if self.session.borrow().is_none() => report::Subject::Post {
                uri: String::new(),
                cid: String::new(),
            },
            _ => {
                self.toasts.add_toast(adw::Toast::new(&gettext(
                    "Ce post ne peut pas être signalé.",
                )));
                return;
            }
        };
        self.report(subject);
    }

    fn report_author(self: &Rc<Self>, handle: &str) {
        self.report(report::Subject::Account(handle.to_owned()));
    }

    fn report(self: &Rc<Self>, subject: report::Subject) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let demo = self.session.borrow().is_none();
        let weak = Rc::downgrade(self);
        report::present(
            &window,
            self.session.borrow().clone(),
            subject,
            move |result| {
                let Some(state) = weak.upgrade() else { return };
                let message = match result {
                    Ok(()) if demo => gettext("Mode démonstration : rien n'est envoyé."),
                    Ok(()) => gettext("Signalement envoyé. Merci."),
                    Err(error) if error.expired => return state.session_expired(&error.message),
                    Err(error) => error.message,
                };
                state.toasts.add_toast(adw::Toast::new(&message));
            },
        );
    }

    /// Bloquer un compte, après confirmation.
    fn confirm_block(self: &Rc<Self>, handle: &str) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Bloquer @{} ?").replace("{}", handle)),
            Some(&gettext(
                "Ses posts et son profil vous seront cachés, et ce compte ne pourra plus interagir avec vous. Le blocage est public.",
            )),
        );
        dialog.add_responses(&[
            ("cancel", &gettext("Annuler")),
            ("block", &gettext("Bloquer")),
        ]);
        dialog.set_response_appearance("block", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let (weak, handle) = (Rc::downgrade(self), handle.to_owned());
        dialog.connect_response(Some("block"), move |_, _| {
            let Some(state) = weak.upgrade() else { return };
            let Some(session) = state.session.borrow().clone() else {
                state.toasts.add_toast(adw::Toast::new(&gettext(
                    "Mode démonstration : rien n'est enregistré.",
                )));
                return;
            };
            let task = runtime().spawn(moderation::block(session, handle.clone()));
            let (weak, handle) = (Rc::downgrade(&state), handle.clone());
            glib::spawn_future_local(async move {
                let result = task
                    .await
                    .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Requête interrompue."))));
                let Some(state) = weak.upgrade() else { return };
                match result {
                    Ok(_) => {
                        state.toasts.add_toast(adw::Toast::new(
                            &gettext("@{} est bloqué.").replace("{}", &handle),
                        ));
                        state.load_all();
                    }
                    Err(error) if error.expired => state.session_expired(&error.message),
                    Err(error) => state.toasts.add_toast(adw::Toast::new(&error.message)),
                }
            });
        });
        dialog.present(Some(&window));
    }

    /// Pages Signets et Listes, pour le compte connecté ou la démonstration.
    fn update_bookmarks_and_lists(self: &Rc<Self>) {
        // Signets de démonstration : deux faux posts.
        let demo: Vec<Post> = data::posts(data::Feed::Following)
            .into_iter()
            .filter(|post| post.media.is_some() || post.handle.starts_with("pierre"))
            .map(|post| Post {
                bookmarked: true,
                ..post
            })
            .collect();
        let bookmarks = FeedPage::new(
            &gettext("Signets"),
            api::Source::Bookmarks,
            demo,
            self.profile_host(),
        );
        self.bookmarks_bin.set_child(Some(&bookmarks.root));
        let lists = ListsPage::new(self.profile_host());
        self.lists_bin.set_child(Some(&lists.root));
        // Flux : un changement des flux épinglés change les colonnes possibles.
        let weak = Rc::downgrade(self);
        let feeds = crate::feeds::FeedsPage::new(self.profile_host(), move || {
            if let Some(state) = weak.upgrade() {
                state.load_pinned_feeds();
            }
        });
        self.feeds_bin.set_child(Some(&feeds.root));
        self.other_pages
            .replace(vec![bookmarks as Rc<dyn std::any::Any>, lists, feeds]);
    }

    /// Page Messages, pour le compte connecté ou la démonstration.
    fn update_messages(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let page = MessagesPage::new(self.profile_host(), move |count| {
            if let Some(state) = weak.upgrade() {
                state.set_messages_unread(count);
            }
        });
        page.root.set_collapsed(self.layout() == Layout::Single);
        self.messages_bin.set_child(Some(&page.root));
        self.messages.replace(Some(page));
    }

    fn set_messages_unread(self: &Rc<Self>, count: u32) {
        if self.messages_unread.replace(count) == count {
            return;
        }
        self.messages_page.set_badge_number(count);
        self.messages_page.set_needs_attention(count > 0);
        self.rebuild_sidebar();
    }

    /// Page Explorer, pour le compte connecté ou la démonstration.
    fn update_explore(self: &Rc<Self>) {
        let page = ExplorePage::new(self.profile_host());
        self.explore_bin.set_child(Some(&page.root));
        self.explore.replace(Some(page));
    }

    /// Ouvre la page Messages sur la conversation avec ce compte.
    fn message(&self, did: &str) {
        self.stack.set_visible_child_name("messages");
        if let Some(page) = self.messages.borrow().as_ref() {
            page.start_with(did, did);
        }
    }

    /// Rechercher (Ctrl+K) : ouvre Explorer, le champ de recherche prêt.
    fn focus_search(&self) {
        self.stack.set_visible_child_name("explore");
        if let Some(page) = self.explore.borrow().as_ref() {
            page.entry.grab_focus();
        }
    }

    /// Page « Profil » : mon profil, ou une invitation à se connecter.
    fn update_my_profile(self: &Rc<Self>) {
        let session = self.session.borrow().clone();
        match session {
            Some(session) => {
                let page = ProfilePage::new(&session.account.did, self.profile_host());
                self.my_profile_bin.set_child(Some(&page.root));
                self.my_profile.replace(Some(page));
            }
            None => {
                self.my_profile.replace(None);
                let view = adw::ToolbarView::new();
                view.add_top_bar(&adw::HeaderBar::new());
                view.set_content(Some(
                    &adw::StatusPage::builder()
                        .icon_name("avatar-default-symbolic")
                        .title(gettext("Profil"))
                        .description(gettext("Connectez-vous pour voir votre profil."))
                        .build(),
                ));
                self.my_profile_bin.set_child(Some(&view));
            }
        }
    }

    fn clear_thread(&self) {
        self.shown_uri.replace(None);
        self.pane.show(None);
        self.stacked.show(None);
        self.nav.pop_to_tag("main");
    }

    /// Applique `f` à la colonne désignée, si elle est toujours ouverte.
    fn with_column(&self, target: Target, f: impl FnOnce(&Column)) {
        match target {
            Target::CompactNotifications => f(&self.compact_notifications),
            Target::Home(kind) => {
                if let Some(column) = self.columns.borrow().iter().find(|c| c.kind == kind) {
                    f(column);
                }
            }
        }
    }

    /// Charge une colonne depuis le début, ou sa page suivante (`more`).
    /// Sans compte, faux posts.
    fn load(self: &Rc<Self>, target: Target, more: bool) {
        let session = self.session.borrow().clone();
        self.with_column(target, |column| {
            let (session, source) = match (session, column.source()) {
                (None, _) => {
                    if !more {
                        column.show_demo();
                        let weak = Rc::downgrade(self);
                        glib::idle_add_local_once(move || {
                            if let Some(state) = weak.upgrade() {
                                state.refresh_unread();
                            }
                        });
                    }
                    return;
                }
                (Some(_), None) => {
                    if !more {
                        column.show_unavailable();
                    }
                    return;
                }
                (Some(session), Some(source)) => (session, source),
            };
            let Some(load) = column.begin_load(more) else {
                return;
            };
            let task = runtime().spawn(api::load(session, source, load.cursor.clone()));
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                let result = task.await.unwrap_or_else(|_| {
                    Err(api::ApiError::new(gettext(
                        "Le chargement a été interrompu.",
                    )))
                });
                let Some(state) = weak.upgrade() else { return };
                if let Err(error) = &result
                    && error.expired
                {
                    state.session_expired(&error.message);
                    return;
                }
                state.with_column(target, |column| column.finish_load(&load, result));
                state.refresh_unread();
            });
        });
    }

    /// Session inutilisable : la retirer du trousseau et revenir à l'écran
    /// de connexion, avec le message.
    fn session_expired(self: &Rc<Self>, message: &str) {
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let account = session.account.clone();
        self.login.set_identifier(&account.handle);
        runtime().spawn(async move {
            let _ = auth::logout(&account).await;
        });
        self.leave(Some(message));
    }

    fn set_unread(self: &Rc<Self>, count: u32) {
        if self.unread.replace(count) == count {
            return;
        }
        self.notifications_page.set_badge_number(count);
        self.notifications_page.set_needs_attention(count > 0);
        self.rebuild_sidebar();
    }

    /// Vérifie toutes les minutes s'il y a de nouvelles notifications.
    fn start_polling(self: &Rc<Self>) {
        self.stop_polling();
        if self.session.borrow().is_none() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_seconds_local(POLL_SECONDS, move || {
            let Some(state) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            state.poll_unread();
            // Non lues des autres comptes, dans le menu principal.
            state.refresh_accounts();
            glib::ControlFlow::Continue
        });
        self.poll.replace(Some(id));
    }

    fn stop_polling(&self) {
        if let Some(id) = self.poll.take() {
            id.remove();
        }
    }

    /// Plus de notifications non vues qu'affiché : recharger les colonnes de
    /// notifications et, si la fenêtre n'est pas au premier plan, prévenir
    /// par une notification du bureau.
    fn poll_unread(self: &Rc<Self>) {
        let Some(session) = self.session.borrow().clone() else {
            return;
        };
        let task = runtime().spawn(api::unread_count(session));
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok(Ok(count)) = task.await else { return };
            let Some(state) = weak.upgrade() else { return };
            if count <= state.unread.get() {
                return;
            }
            state.load(Target::Home(ColumnKind::Notifications), false);
            state.load(Target::CompactNotifications, false);
            state.set_unread(count);
            if !state.should_notify_desktop() {
                return;
            }
            // La plus récente, pour le texte de la notification du bureau.
            let Some(session) = state.session.borrow().clone() else {
                return;
            };
            let task = runtime().spawn(api::load(session, api::Source::Notifications, None));
            let posts = task
                .await
                .ok()
                .and_then(Result::ok)
                .map(|page| page.posts)
                .unwrap_or_default();
            state.notify_desktop(&posts, count);
        });
    }

    /// Fenêtre en arrière-plan et réglage activé.
    fn should_notify_desktop(&self) -> bool {
        self.window.upgrade().is_some_and(|w| !w.is_active())
            && self.settings.boolean("desktop-notifications")
    }

    fn notify_desktop(&self, posts: &[Post], count: u32) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if !self.should_notify_desktop() {
            return;
        }
        let Some(app) = window.application() else {
            return;
        };
        let (title, body) = crate::desktop::message(posts, count);
        let notification = gio::Notification::new(&title);
        notification.set_body(Some(&body));
        notification.set_default_action("app.show-notifications");
        app.send_notification(Some(UNREAD_NOTIFICATION), &notification);
    }

    /// Recalcule le nombre de notifications non vues d'après les colonnes
    /// chargées.
    fn refresh_unread(self: &Rc<Self>) {
        let mut count = 0;
        for target in [
            Target::CompactNotifications,
            Target::Home(ColumnKind::Notifications),
        ] {
            self.with_column(target, |column| count = count.max(column.unread_count()));
        }
        self.set_unread(count);
    }

    fn is_notifications_list(&self, list: &gtk::ListBox) -> bool {
        list == &self.compact_notifications.list
            || self
                .columns
                .borrow()
                .iter()
                .any(|c| c.kind == ColumnKind::Notifications && &c.list == list)
    }

    /// Ouvrir une notification les marque toutes comme vues, à l'écran et
    /// sur Bluesky.
    fn mark_notifications_seen(self: &Rc<Self>) {
        if self.unread.get() == 0 {
            return;
        }
        self.with_column(Target::CompactNotifications, Column::mark_all_read);
        self.with_column(
            Target::Home(ColumnKind::Notifications),
            Column::mark_all_read,
        );
        self.set_unread(0);
        if let Some(app) = self.window.upgrade().and_then(|w| w.application()) {
            app.withdraw_notification(UNREAD_NOTIFICATION);
        }
        if let Some(session) = self.session.borrow().clone() {
            runtime().spawn(async move {
                if let Err(error) = api::mark_notifications_seen(session).await {
                    glib::g_debug!("tsubame", "notifications non marquées : {}", error.message);
                }
            });
        }
    }

    /// Aime ou reposte un post (ou annule) : l'affichage change tout de
    /// suite, puis Bluesky confirme ; en cas d'échec, l'affichage revient en
    /// arrière et un message l'explique. Sans compte, la bascule est locale.
    fn toggle(self: &Rc<Self>, key: &str, which: Interaction) {
        let Some(entry) = interactions::find(key) else {
            return;
        };
        let Some(change) = entry.begin(which) else {
            return;
        };
        let session = self.session.borrow().clone();
        let (Some(session), Some(uri), Some(cid)) = (session, entry.uri.clone(), entry.cid.clone())
        else {
            entry.finish(which, &change, Ok(None));
            return;
        };
        let task = runtime().spawn({
            let change = change.clone();
            async move {
                match (which, change) {
                    // Signet : appels dédiés, par l'adresse du post. Surtout
                    // pas `delete`, qui supprimerait le post lui-même.
                    (Interaction::Bookmark, Change::Do) => {
                        api::bookmark(session, uri, cid).await.map(|()| None)
                    }
                    (Interaction::Bookmark, Change::Undo(_)) => {
                        api::unbookmark(session, uri).await.map(|()| None)
                    }
                    (_, Change::Do) => api::create(session, which, uri, cid).await.map(Some),
                    (_, Change::Undo(Some(record))) => {
                        api::delete(session, record).await.map(|()| None)
                    }
                    (_, Change::Undo(None)) => Ok(None),
                }
            }
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = task
                .await
                .unwrap_or_else(|_| Err(api::ApiError::new(gettext("Requête interrompue."))));
            match result {
                Ok(record) => entry.finish(which, &change, Ok(record)),
                Err(error) => {
                    entry.finish(which, &change, Err(()));
                    let Some(state) = weak.upgrade() else { return };
                    if error.expired {
                        state.session_expired(&error.message);
                        return;
                    }
                    let title = match (which, &change) {
                        (Interaction::Like, Change::Do) => {
                            gettext("Le j'aime n'a pas été enregistré.")
                        }
                        (Interaction::Like, Change::Undo(_)) => {
                            gettext("Le j'aime n'a pas été retiré.")
                        }
                        (Interaction::Repost, Change::Do) => {
                            gettext("Le repost n'a pas été enregistré.")
                        }
                        (Interaction::Repost, Change::Undo(_)) => {
                            gettext("Le repost n'a pas été retiré.")
                        }
                        (Interaction::Bookmark, Change::Do) => {
                            gettext("Le post n'a pas été ajouté aux signets.")
                        }
                        (Interaction::Bookmark, Change::Undo(_)) => {
                            gettext("Le post n'a pas été retiré des signets.")
                        }
                    };
                    let toast = adw::Toast::new(&title);
                    toast.set_timeout(5);
                    glib::g_debug!("tsubame", "{title} {}", error.message);
                    state.toasts.add_toast(toast);
                }
            }
        });
    }

    fn load_all(self: &Rc<Self>) {
        let kinds: Vec<_> = self.columns.borrow().iter().map(|c| c.kind).collect();
        for kind in kinds {
            self.load(Target::Home(kind), false);
        }
        self.load(Target::CompactNotifications, false);
    }

    /// Actualise la colonne affichée (F5, Ctrl+R).
    fn refresh_current(self: &Rc<Self>) {
        if self.stack.visible_child_name().as_deref() == Some("notifications") {
            self.load(Target::CompactNotifications, false);
        } else if let Some(kind) = self.current_kind() {
            self.load(Target::Home(kind), false);
        }
    }

    /// Aux paliers étroits, ouvrir un post empile la page de discussion.
    fn post_activated(&self) {
        if self.pane_hidden() && self.nav.visible_page().as_ref() != Some(&self.thread_page) {
            self.nav.push(&self.thread_page);
        }
    }
}

/// Nouvel indice d'une colonne glissée depuis `from` et déposée avant ou
/// après la colonne d'indice `over`, ou `None` si elle ne bouge pas.
pub(crate) fn drop_index(from: usize, over: usize, after: bool) -> Option<usize> {
    let insert_at = over + usize::from(after);
    // Retirer la colonne décale celles qui la suivent.
    let to = if from < insert_at {
        insert_at - 1
    } else {
        insert_at
    };
    (to != from).then_some(to)
}

/// Trait de dépôt au-dessus (`Some(false)`) ou en dessous (`Some(true)`)
/// d'une rangée, ou aucun.
pub(crate) fn show_drop_marker(row: &gtk::Widget, after: Option<bool>) {
    row.set_css_classes(
        &row.css_classes()
            .iter()
            .map(|c| c.as_str())
            .filter(|c| *c != "drop-before" && *c != "drop-after")
            .chain(after.map(|after| if after { "drop-after" } else { "drop-before" }))
            .collect::<Vec<_>>(),
    );
}

fn install_actions(window: &adw::ApplicationWindow, state: &Rc<State>) {
    // Une réponse ouverte depuis la discussion la remplace (comme un post choisi dans une
    // colonne) ; le post auquel elle répond reste en rappel au-dessus.
    for view in [&state.pane, &state.stacked] {
        let weak = Rc::downgrade(state);
        view.connect_reply_activated(move |reply| {
            if let Some(state) = weak.upgrade() {
                state.show_post(reply);
            }
        });
    }
    let weak = Rc::downgrade(state);
    let win = window.downgrade();
    state.logout_action.connect_activate(move |_, _| {
        if let (Some(state), Some(window)) = (weak.upgrade(), win.upgrade()) {
            state.confirm_logout(&window);
        }
    });
    state.logout_action.set_enabled(false);
    window.add_action(&state.logout_action);

    fn kind_action(
        name: &str,
        state: &Rc<State>,
        f: impl Fn(&Rc<State>, ColumnKind) + 'static,
    ) -> gio::SimpleAction {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let state: Weak<State> = Rc::downgrade(state);
        action.connect_activate(move |_, param| {
            let kind = param
                .and_then(|p| p.get::<String>())
                .and_then(|id| ColumnKind::from_id(&id));
            if let (Some(state), Some(kind)) = (state.upgrade(), kind) {
                f(&state, kind);
            }
        });
        action
    }
    window.add_action(&kind_action("add-column", state, |s, k| s.open_column(k)));
    window.add_action(&kind_action("close-column", state, |s, k| {
        s.close_column(k)
    }));
    window.add_action(&kind_action("show-column", state, |s, k| s.show_column(k)));
    let open_profile = gio::SimpleAction::new("open-profile", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    open_profile.connect_activate(move |_, param| {
        if let (Some(state), Some(actor)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.open_profile(actor);
        }
    });
    window.add_action(&open_profile);
    let open_tag = gio::SimpleAction::new("open-tag", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    open_tag.connect_activate(move |_, param| {
        if let (Some(state), Some(tag)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.open_tag(tag);
        }
    });
    window.add_action(&open_tag);
    let switch = gio::SimpleAction::new("switch-account", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    switch.connect_activate(move |_, param| {
        if let (Some(state), Some(did)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.switch_account(did);
        }
    });
    window.add_action(&switch);
    let add_account = gio::SimpleAction::new("add-account", None);
    let weak = Rc::downgrade(state);
    add_account.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.add_account();
        }
    });
    window.add_action(&add_account);
    let message = gio::SimpleAction::new("message", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    message.connect_activate(move |_, param| {
        if let (Some(state), Some(did)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.message(did);
        }
    });
    window.add_action(&message);

    let preferences = gio::SimpleAction::new("preferences", None);
    let weak = Rc::downgrade(state);
    preferences.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.show_preferences();
        }
    });
    window.add_action(&preferences);
    for (name, handler) in [
        ("copy-link", State::copy_link as fn(&Rc<State>, &str)),
        ("send-post", State::send_post),
        ("translate", State::translate),
        ("mute-author", State::mute_author),
        ("block-author", State::confirm_block),
        ("report-post", State::report_post),
        ("report-author", State::report_author),
        ("delete-post", State::confirm_delete),
        ("show-likers", State::show_likers),
        ("show-reposters", State::show_reposters),
        ("pin-post", State::toggle_pin),
    ] {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(state);
        action.connect_activate(move |_, param| {
            if let (Some(state), Some(value)) = (weak.upgrade(), param.and_then(|p| p.str())) {
                handler(&state, value);
            }
        });
        window.add_action(&action);
    }

    let search = gio::SimpleAction::new("search", None);
    let weak = Rc::downgrade(state);
    search.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.focus_search();
        }
    });
    window.add_action(&search);

    let compose = gio::SimpleAction::new("compose", None);
    let weak = Rc::downgrade(state);
    compose.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.compose(None, None);
        }
    });
    window.add_action(&compose);
    let reply = gio::SimpleAction::new("reply", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    reply.connect_activate(move |_, param| {
        if let (Some(state), Some(key)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.compose(Some(key), None);
        }
    });
    window.add_action(&reply);
    let quote = gio::SimpleAction::new("quote", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    quote.connect_activate(move |_, param| {
        if let (Some(state), Some(key)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.compose(None, Some(key));
        }
    });
    window.add_action(&quote);
    let open_post = gio::SimpleAction::new("open-post", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    open_post.connect_activate(move |_, param| {
        if let (Some(state), Some(key)) = (weak.upgrade(), param.and_then(|p| p.str()))
            && let Some(entry) = interactions::find(key)
        {
            // Depuis les colonnes, avec le volet visible : le post s'y affiche, comme une
            // carte choisie. Sinon (volet masqué, ou depuis une page de discussion), il s'empile.
            let at_home = state
                .nav
                .visible_page()
                .is_some_and(|page| state.nav.previous_page(&page).is_none());
            if at_home && !state.pane_hidden() {
                state.show_post(entry.post());
            } else {
                state.open_post_page(entry.post());
            }
        }
    });
    window.add_action(&open_post);
    // Post connu par sa seule adresse (post partagé dans un message).
    let open_post_uri = gio::SimpleAction::new("open-post-uri", Some(glib::VariantTy::STRING));
    let weak = Rc::downgrade(state);
    open_post_uri.connect_activate(move |_, param| {
        if let (Some(state), Some(uri)) = (weak.upgrade(), param.and_then(|p| p.str())) {
            state.open_post_uri(uri);
        }
    });
    window.add_action(&open_post_uri);
    let reload_pinned = gio::SimpleAction::new("reload-pinned", None);
    let weak = Rc::downgrade(state);
    reload_pinned.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.load_pinned_feeds();
        }
    });
    window.add_action(&reload_pinned);

    for (name, which) in [
        ("toggle-like", Interaction::Like),
        ("toggle-repost", Interaction::Repost),
        ("toggle-bookmark", Interaction::Bookmark),
    ] {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(state);
        action.connect_activate(move |_, param| {
            if let (Some(state), Some(key)) = (weak.upgrade(), param.and_then(|p| p.str())) {
                state.toggle(key, which);
            }
        });
        window.add_action(&action);
    }
    window.add_action(&kind_action("refresh-column", state, |s, k| {
        s.load(Target::Home(k), false)
    }));
    window.add_action(&kind_action("move-column-left", state, |s, k| {
        s.move_column(k, -1)
    }));
    window.add_action(&kind_action("move-column-right", state, |s, k| {
        s.move_column(k, 1)
    }));
    for (name, delta) in [("move-current-left", -1), ("move-current-right", 1)] {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(state);
        action.connect_activate(move |_, _| {
            if let Some(state) = weak.upgrade()
                && let Some(kind) = state.current_kind()
            {
                state.move_column(kind, delta);
            }
        });
        window.add_action(&action);
    }

    let refresh = gio::SimpleAction::new("refresh", None);
    let weak = Rc::downgrade(state);
    refresh.connect_activate(move |_, _| {
        if let Some(state) = weak.upgrade() {
            state.refresh_current();
        }
    });
    window.add_action(&refresh);

    for (name, delta) in [("next-column", 1), ("previous-column", -1)] {
        let action = gio::SimpleAction::new(name, None);
        let weak = Rc::downgrade(state);
        action.connect_activate(move |_, _| {
            if let Some(state) = weak.upgrade() {
                state.step_column(delta);
            }
        });
        window.add_action(&action);
    }
}

/// Intervalle de vérification des notifications, en secondes.
const POLL_SECONDS: u32 = 60;
/// Identifiant de la notification du bureau, remplacée à chaque envoi.
const UNREAD_NOTIFICATION: &str = "unread";

pub fn build(app: &adw::Application) -> adw::ApplicationWindow {
    let columns_menu = gio::Menu::new();
    let add_menu = gio::Menu::new();

    // Discussion : volet à droite des colonnes, ou page empilée.
    let pane = ThreadView::new();
    let stacked = ThreadView::new();
    let thread_page = adw::NavigationPage::builder()
        .tag("thread")
        .title(gettext("Discussion"))
        .child(&stacked.root)
        .build();

    // Colonnes, et ce qui les remplace quand aucune n'est ouverte.
    let columns_view = ColumnsView::default();
    columns_view.set_pane(&pane.root);
    let no_columns = adw::ToolbarView::new();
    let no_columns_header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new("", ""))
        .show_end_title_buttons(false)
        .build();
    no_columns.add_top_bar(&no_columns_header);
    let add_from_empty = add_column_button(&add_menu, &["pill", "suggested-action"]);
    add_from_empty.set_halign(gtk::Align::Center);
    no_columns.set_content(Some(
        &adw::StatusPage::builder()
            .icon_name("view-list-symbolic")
            .title(gettext("Aucune colonne ouverte"))
            .child(&add_from_empty)
            .build(),
    ));

    // Pages.
    let stack = adw::ViewStack::new();
    stack.add_titled_with_icon(
        &columns_view,
        Some("home"),
        &gettext("Accueil"),
        "go-home-symbolic",
    );
    let pages = other_pages();
    let explore = &pages[0];
    // Explorer : construite à l'entrée dans l'application (compte ou
    // démonstration).
    let explore_bin = adw::Bin::new();
    stack.add_titled_with_icon(
        &explore_bin,
        Some(explore.name),
        &explore.title,
        explore.icon,
    );
    // En palier compact, la barre du bas a son propre onglet Notifications,
    // comme dans la maquette Mobile. Aux autres paliers, les notifications
    // sont une colonne.
    let compact_notifications = Column::new(ColumnKind::Notifications, &columns_menu);
    compact_notifications.set_standalone();
    let notifications = stack.add_titled_with_icon(
        &compact_notifications.root,
        Some("notifications"),
        &gettext("Notifications"),
        ColumnKind::Notifications.icon(),
    );
    notifications.set_visible(false);
    let mut hidden_when_compact = Vec::new();
    // « Profil » : mon profil une fois connecté. « Messages » : construite à
    // l'entrée dans l'application.
    let my_profile_bin = adw::Bin::new();
    let messages_bin = adw::Bin::new();
    let bookmarks_bin = adw::Bin::new();
    let lists_bin = adw::Bin::new();
    let feeds_bin = adw::Bin::new();
    let mut messages_stack_page = None;
    for page in &pages[1..] {
        let child: gtk::Widget = match page.name {
            "profile" => my_profile_bin.clone().upcast(),
            "messages" => messages_bin.clone().upcast(),
            "bookmarks" => bookmarks_bin.clone().upcast(),
            "lists" => lists_bin.clone().upcast(),
            "feeds" => feeds_bin.clone().upcast(),
            _ => placeholder_page(page.icon, &page.title).upcast(),
        };
        let stack_page =
            stack.add_titled_with_icon(&child, Some(page.name), &page.title, page.icon);
        if let Some(badge) = page.badge {
            stack_page.set_badge_number(badge);
            stack_page.set_needs_attention(true);
        }
        if page.name == "messages" {
            messages_stack_page = Some(stack_page);
        } else {
            hidden_when_compact.push(stack_page);
        }
    }

    let switcher_bar = adw::ViewSwitcherBar::builder().stack(&stack).build();
    // En palier compact, « Nouveau post » flotte au-dessus des pages, comme
    // dans la maquette Mobile.
    let fab = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .action_name("win.compose")
        .halign(gtk::Align::End)
        .valign(gtk::Align::End)
        .visible(false)
        .tooltip_text(gettext("Nouveau post"))
        .css_classes(["circular", "suggested-action", "compose-fab"])
        .build();
    fab.update_property(&[gtk::accessible::Property::Label(&gettext("Nouveau post"))]);
    let with_fab = gtk::Overlay::builder().child(&stack).build();
    with_fab.add_overlay(&fab);
    let main_view = adw::ToolbarView::builder().content(&with_fab).build();
    main_view.add_bottom_bar(&switcher_bar);
    let nav = adw::NavigationView::new();
    nav.add(
        &adw::NavigationPage::builder()
            .tag("main")
            .title("Tsubame")
            .child(&main_view)
            .build(),
    );

    // Barre latérale.
    let sidebar_list = gtk::ListBox::builder()
        .css_classes(["navigation-sidebar"])
        .build();
    sidebar_list.update_property(&[gtk::accessible::Property::Label(&gettext("Navigation"))]);
    let menu = gio::Menu::new();
    let accounts_menu = gio::Menu::new();
    menu.append_section(None, &accounts_menu);
    let account_section = gio::Menu::new();
    account_section.append(Some(&gettext("Préférences")), Some("win.preferences"));
    account_section.append(Some(&gettext("Se déconnecter…")), Some("win.logout"));
    menu.append_section(None, &account_section);
    let about_section = gio::Menu::new();
    about_section.append(Some(&gettext("À propos de Tsubame")), Some("app.about"));
    menu.append_section(None, &about_section);
    let menu_button = gtk::MenuButton::builder()
        .icon_name("open-menu-symbolic")
        .menu_model(&menu)
        .primary(true)
        .tooltip_text(gettext("Menu principal"))
        .build();
    menu_button.update_property(&[gtk::accessible::Property::Label(&gettext("Menu principal"))]);
    // Le sous-titre affiche le compte connecté.
    let sidebar_title = adw::WindowTitle::new("Tsubame", "");
    let sidebar_header = adw::HeaderBar::builder()
        .title_widget(&sidebar_title)
        .build();
    sidebar_header.pack_end(&menu_button);
    // « Nouveau post », comme dans la maquette Colonnes.
    let new_post = gtk::Button::builder()
        .icon_name("document-edit-symbolic")
        .action_name("win.compose")
        .tooltip_text(gettext("Nouveau post"))
        .css_classes(["suggested-action"])
        .build();
    new_post.update_property(&[gtk::accessible::Property::Label(&gettext("Nouveau post"))]);
    sidebar_header.pack_start(&new_post);
    let sidebar_view = adw::ToolbarView::new();
    sidebar_view.add_top_bar(&sidebar_header);
    sidebar_view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&sidebar_list)
            .build(),
    ));

    let outer_split = adw::OverlaySplitView::builder()
        .sidebar(&sidebar_view)
        .content(&nav)
        .min_sidebar_width(200.0)
        .max_sidebar_width(260.0)
        .build();

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Tsubame")
        .default_width(1280)
        .default_height(800)
        .width_request(360)
        .height_request(294)
        .build();

    // À la racine : l'écran de connexion ou l'application.
    let login = LoginPage::new();
    // Chaque écran n'impose que sa propre largeur : l'écran de connexion, caché, ne doit pas
    // élargir l'application (sinon, en palier mobile, la droite de la fenêtre est rognée).
    let root_stack = gtk::Stack::builder()
        .transition_type(gtk::StackTransitionType::Crossfade)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .build();
    root_stack.add_named(&login.root, Some("login"));
    root_stack.add_named(&outer_split, Some("main"));
    // Messages brefs (échec d'un j'aime…) au-dessus de tout le reste.
    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&root_stack));
    window.set_content(Some(&toasts));

    let narrow = adw::Breakpoint::new(adw::BreakpointCondition::parse(NARROW_BREAKPOINT).unwrap());
    let compact =
        adw::Breakpoint::new(adw::BreakpointCondition::parse(COMPACT_BREAKPOINT).unwrap());

    let state = Rc::new(State {
        stack: stack.clone(),
        outer_split: outer_split.clone(),
        nav,
        thread_page,
        sidebar_list: sidebar_list.clone(),
        sidebar_items: RefCell::default(),
        syncing: Cell::new(false),
        columns_view: columns_view.clone(),
        columns: RefCell::default(),
        current: Cell::new(0),
        no_columns,
        no_columns_header,
        columns_menu,
        add_menu: add_menu.clone(),
        add_button: add_column_button(&add_menu, &["flat", "add-column"]),
        pages,
        pane,
        stacked,
        compact_notifications,
        settings: crate::settings::settings(),
        window: window.downgrade(),
        compact: compact.clone(),
        visible_columns: RefCell::default(),
        root_stack: root_stack.clone(),
        toasts: toasts.clone(),
        my_profile_bin,
        my_profile: RefCell::default(),
        messages_bin,
        bookmarks_bin,
        lists_bin,
        feeds_bin,
        other_pages: RefCell::default(),
        messages: RefCell::default(),
        messages_page: messages_stack_page.expect("page Messages"),
        messages_unread: Cell::new(0),
        pinned: RefCell::default(),
        explore_bin,
        explore: RefCell::default(),
        login: login.clone(),
        sidebar_title,
        session: RefCell::default(),
        shown_uri: RefCell::default(),
        unread: Cell::new(0),
        notifications_page: notifications.clone(),
        logout_action: gio::SimpleAction::new("logout", None),
        accounts_menu,
        known_accounts: RefCell::default(),
        other_sessions: RefCell::default(),
        poll: RefCell::default(),
    });
    state.connect_column(&state.compact_notifications, Target::CompactNotifications);
    install_actions(&window, &state);

    // Position du volet : action à état liée au réglage, que les boutons du
    // sélecteur reflètent d'eux-mêmes.
    window.add_action(&state.settings.create_action("pane-position"));
    let weak = Rc::downgrade(&state);
    state
        .settings
        .connect_changed(Some("pane-position"), move |_, _| {
            if let Some(state) = weak.upgrade() {
                state.update_layout();
            }
        });
    // Langues des posts affichés : filtre des fils, rechargés au changement.
    moderation::set_content_languages(
        state
            .settings
            .strv("content-languages")
            .iter()
            .map(|l| l.to_string())
            .collect(),
    );
    let weak = Rc::downgrade(&state);
    state
        .settings
        .connect_changed(Some("content-languages"), move |settings, key| {
            moderation::set_content_languages(
                settings.strv(key).iter().map(|l| l.to_string()).collect(),
            );
            if let Some(state) = weak.upgrade() {
                state.load_all();
            }
        });
    let weak = Rc::downgrade(&state);
    columns_view.connect_visible_changed(move |visible| {
        if let Some(state) = weak.upgrade() {
            *state.visible_columns.borrow_mut() = visible;
            state.update_window_controls();
        }
    });

    // En-têtes de section : « Colonnes ouvertes » puis « Ailleurs ».
    let weak = Rc::downgrade(&state);
    sidebar_list.set_header_func(move |row, _| {
        let Some(state) = weak.upgrade() else { return };
        let item = state
            .sidebar_items
            .borrow()
            .get(row.index() as usize)
            .copied();
        let title = match item {
            _ if row.index() == 0 => Some(gettext("Colonnes ouvertes")),
            Some(SidebarItem::Page(name)) if name == state.pages[0].name => {
                Some(gettext("Ailleurs"))
            }
            _ => None,
        };
        row.set_header(title.map(|t| section_header(&t)).as_ref());
    });
    let weak = Rc::downgrade(&state);
    sidebar_list.connect_row_selected(move |_, row| {
        if let (Some(state), Some(row)) = (weak.upgrade(), row) {
            state.sidebar_selected(row);
        }
    });
    let weak = Rc::downgrade(&state);
    stack.connect_visible_child_name_notify(move |_| {
        if let Some(state) = weak.upgrade() {
            state.sync_sidebar();
        }
    });

    // Paliers d'adaptation. Un seul point de rupture s'applique à la fois :
    // le dernier ajouté parmi ceux qui correspondent, d'où la répétition.
    compact.add_setter(&outer_split, "collapsed", Some(&true.to_value()));
    compact.add_setter(&outer_split, "show-sidebar", Some(&false.to_value()));
    compact.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
    compact.add_setter(&fab, "visible", Some(&true.to_value()));
    compact.add_setter(&notifications, "visible", Some(&true.to_value()));
    // La barre du bas ne garde que les quatre destinations principales.
    for page in &hidden_when_compact {
        compact.add_setter(page, "visible", Some(&false.to_value()));
    }
    for breakpoint in [narrow, compact] {
        // Les setters ne sont appliqués ou rétablis qu'après ces signaux :
        // attendre avant de lire la nouvelle disposition.
        let weak = Rc::downgrade(&state);
        let changed = move || {
            let weak = weak.clone();
            glib::idle_add_local_once(move || {
                if let Some(state) = weak.upgrade() {
                    state.update_layout();
                }
            });
        };
        let on_unapply = changed.clone();
        breakpoint.connect_apply(move |_| changed());
        breakpoint.connect_unapply(move |_| on_unapply());
        window.add_breakpoint(breakpoint);
    }

    // Colonnes enregistrées (Following et Notifications au premier
    // lancement), la première au premier plan.
    columns_view.append_column(&state.no_columns);
    // Notifications est toujours ouverte, la dernière.
    let saved: Vec<ColumnKind> = state
        .settings
        .strv("columns")
        .iter()
        .filter_map(|id| ColumnKind::from_id(id))
        .filter(|kind| *kind != ColumnKind::Notifications)
        .chain([ColumnKind::Notifications])
        .collect();
    for kind in &saved {
        state.open_column(*kind);
    }
    state.columns_changed();
    if let Some(first) = saved.first() {
        state.show_column(*first);
    }

    state.update_layout();

    let weak = Rc::downgrade(&state);
    login.connect_logged_in(move |session| {
        if let Some(state) = weak.upgrade() {
            state.enter(session);
        }
    });
    state.restore_session();

    // Les gestionnaires ne gardent qu'une référence faible à l'état ; la
    // fenêtre garde la seule référence forte, libérée avec elle.
    // Clic sur la notification du bureau : la fenêtre, colonne Notifications.
    let show_notifications = gio::SimpleAction::new("show-notifications", None);
    let weak = Rc::downgrade(&state);
    show_notifications.connect_activate(move |_, _| {
        let Some(state) = weak.upgrade() else { return };
        if let Some(window) = state.window.upgrade() {
            window.present();
        }
        if state
            .columns
            .borrow()
            .iter()
            .any(|c| c.kind == ColumnKind::Notifications)
        {
            state.show_column(ColumnKind::Notifications);
        }
    });
    app.add_action(&show_notifications);
    window.connect_destroy(move |_| {
        let _ = &state;
    });

    let app = app.clone();
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    app.set_accels_for_action("win.compose", &["<Control>n"]);
    app.set_accels_for_action("win.preferences", &["<Control>comma"]);
    app.set_accels_for_action("win.search", &["<Control>k", "<Control>f"]);
    app.set_accels_for_action("win.next-column", &["<Control>Page_Down"]);
    app.set_accels_for_action("win.previous-column", &["<Control>Page_Up"]);
    app.set_accels_for_action("win.move-current-right", &["<Control><Shift>Page_Down"]);
    app.set_accels_for_action("win.move-current-left", &["<Control><Shift>Page_Up"]);
    window
}

#[cfg(test)]
mod tests {
    use super::drop_index;

    #[test]
    fn dropping_moves_to_the_marked_place() {
        // Colonnes A B C D ; on glisse A (0).
        assert_eq!(drop_index(0, 2, false), Some(1)); // avant C : B A C D
        assert_eq!(drop_index(0, 2, true), Some(2)); // après C : B C A D
        assert_eq!(drop_index(0, 3, true), Some(3)); // après D : B C D A
        // On glisse D (3).
        assert_eq!(drop_index(3, 0, false), Some(0)); // avant A : D A B C
        assert_eq!(drop_index(3, 1, true), Some(2)); // après B : A B D C
    }

    #[test]
    fn dropping_next_to_itself_changes_nothing() {
        assert_eq!(drop_index(1, 1, false), None);
        assert_eq!(drop_index(1, 1, true), None);
        assert_eq!(drop_index(1, 0, true), None); // après la précédente
        assert_eq!(drop_index(1, 2, false), None); // avant la suivante
    }
}

/// Adresse de Google Traduction pour `text`, vers `target` (« fr »…), la
/// langue d'origine étant détectée.
pub fn translation_uri(text: &str, target: &str) -> String {
    format!(
        "https://translate.google.com/?sl=auto&tl={}&text={}&op=translate",
        glib::Uri::escape_string(target, None, false),
        glib::Uri::escape_string(text, None, false),
    )
}

#[cfg(test)]
mod translation_tests {
    #[test]
    fn translation_links_escape_the_text() {
        assert_eq!(
            super::translation_uri("Bonjour & à demain #GNOME", "en"),
            "https://translate.google.com/?sl=auto&tl=en&text=Bonjour%20%26%20%C3%A0%20demain%20%23GNOME&op=translate"
        );
    }
}
