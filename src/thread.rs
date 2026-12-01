//! Vue d'une discussion : le post ouvert en grand, puis ses réponses.
//!
//! La fenêtre en crée deux : une dans le volet à côté des colonnes, une dans
//! la page empilée (paliers étroits, volet masqué). Les deux montrent le même
//! post.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};

use crate::data::Post;

/// Rappel qui reçoit une réponse ouverte depuis la discussion.
type OpenReply = Rc<RefCell<Option<Rc<dyn Fn(Post)>>>>;

pub struct ThreadView {
    pub root: adw::ToolbarView,
    header: adw::HeaderBar,
    selector: gtk::Box,
    stack: gtk::Stack,
    content: gtk::Box,
    replies: gtk::Box,
    /// Le post ouvert.
    current: Rc<RefCell<Option<Post>>>,
    open_reply: OpenReply,
}

/// Sélecteur de position du volet de lecture : trois boutons liés à l'action
/// à état `win.pane-position`, qui coche celui de la position courante.
///
/// À remplacer par `AdwToggleGroup` quand la version minimale de libadwaita
/// passera à 1.7.
fn pane_selector() -> gtk::Box {
    let selector = gtk::Box::builder()
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["linked"])
        .build();
    selector.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Disposition du volet de lecture",
    ))]);
    for (position, label) in [
        ("right", gettext("Volet à droite")),
        ("below", gettext("Volet en dessous")),
        ("hidden", gettext("Volet masqué")),
    ] {
        let button = gtk::ToggleButton::builder()
            .icon_name(format!("tsubame-pane-{position}-symbolic"))
            .action_name("win.pane-position")
            .action_target(&position.to_variant())
            .tooltip_text(&label)
            .build();
        button.update_property(&[gtk::accessible::Property::Label(&label)]);
        selector.append(&button);
    }
    selector
}

impl ThreadView {
    pub fn new() -> Self {
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(720)
                    .child(&content)
                    .build(),
            )
            .build();
        let stack = gtk::Stack::new();
        stack.add_named(
            &adw::StatusPage::builder()
                .icon_name(format!("{}-symbolic", crate::APP_ID))
                .title(gettext("Aucun post ouvert"))
                .description(gettext("Choisissez un post pour afficher la discussion."))
                .build(),
            Some("empty"),
        );
        stack.add_named(&scroll, Some("thread"));

        let selector = pane_selector();
        let header = adw::HeaderBar::builder()
            .title_widget(&adw::WindowTitle::new(&gettext("Discussion"), ""))
            .build();
        header.pack_start(&selector);
        let root = adw::ToolbarView::builder().content(&stack).build();
        root.add_top_bar(&header);
        Self {
            root,
            header,
            selector,
            stack,
            content,
            replies: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(12)
                .build(),
            current: Rc::default(),
            open_reply: Rc::default(),
        }
    }

    /// Appelle `f` avec la réponse activée (clic, Entrée), son post parent en rappel.
    pub fn connect_reply_activated(&self, f: impl Fn(Post) + 'static) {
        self.open_reply.replace(Some(Rc::new(f)));
    }

    /// Le sélecteur n'a de sens que sur grand écran.
    pub fn set_selector_visible(&self, visible: bool) {
        self.selector.set_visible(visible);
    }

    /// Le volet porte les boutons de la fenêtre seulement quand il est à
    /// droite ; en dessous, ils sont sur la dernière colonne.
    pub fn set_window_controls(&self, visible: bool) {
        self.header.set_show_end_title_buttons(visible);
    }

    /// Affiche un post. Les faux posts ont leurs réponses avec eux ; pour
    /// un post réel, `set_replies` les ajoute une fois chargées.
    pub fn show(&self, post: Option<&Post>) {
        let Some(post) = post else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        self.current.replace(Some(post.clone()));
        self.content.append(&crate::card::post_detail(post));
        self.content.append(&self.replies);
        if post.uri.is_some() {
            self.set_replies(None);
        } else {
            self.set_replies(Some(Ok(&post.thread)));
        }
        self.stack.set_visible_child_name("thread");
    }

    /// Réponses : `None` pendant le chargement, sinon la liste ou l'erreur.
    pub fn set_replies(&self, replies: Option<Result<&[Post], &str>>) {
        while let Some(child) = self.replies.first_child() {
            self.replies.remove(&child);
        }
        let heading = |text: String| {
            gtk::Label::builder()
                .label(text)
                .xalign(0.0)
                .margin_top(12)
                .wrap(true)
                .css_classes(["heading"])
                .build()
        };
        match replies {
            None => {
                let spinner = gtk::Spinner::builder()
                    .spinning(true)
                    .halign(gtk::Align::Center)
                    .margin_top(12)
                    .build();
                spinner.update_property(&[gtk::accessible::Property::Label(&gettext(
                    "Chargement des réponses",
                ))]);
                self.replies.append(&spinner);
            }
            Some(Err(message)) => {
                let label = heading(message.to_owned());
                label.remove_css_class("heading");
                label.add_css_class("dim-label");
                self.replies.append(&label);
            }
            Some(Ok([])) => {}
            Some(Ok(replies)) => {
                let count = replies.len() as u32;
                self.replies.append(&heading(
                    ngettext("{} réponse", "{} réponses", count).replace("{}", &count.to_string()),
                ));
                // Des cartes comme dans les colonnes : on peut répondre à une réponse, l'aimer…
                // Un clic (ou Entrée) l'ouvre ; ses propres réponses se déplient dessous.
                let current = self.current.borrow().clone().map(summary);
                for reply in replies {
                    self.replies
                        .append(&reply_branch(reply, current.clone(), &self.open_reply, 0));
                }
            }
        }
    }
}

/// Profondeur au-delà de laquelle les réponses ne se décalent plus vers la droite (la colonne
/// resterait sinon trop étroite).
const MAX_INDENT: usize = 4;

/// Post réduit à lui-même, pour le rappel au-dessus d'une réponse ouverte.
fn summary(mut post: Post) -> Post {
    post.thread.clear();
    post.parent = None;
    post
}

/// Une réponse, puis ses propres réponses : repliées sous « Afficher n réponses », décalées
/// vers la droite avec un trait. Au-delà de ce qui est chargé, « Voir les réponses » l'ouvre.
/// `parent` est le post auquel elle répond.
fn reply_branch(reply: &Post, parent: Option<Post>, open: &OpenReply, depth: usize) -> gtk::Box {
    let branch = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["post-list", "thread-replies"])
        .build();
    list.append(&crate::post_list::post_row(reply));
    {
        let (reply, parent, open) = (reply.clone(), parent.clone(), open.clone());
        list.connect_row_activated(move |_, _| {
            let open = open.borrow().clone();
            if let Some(open) = open {
                let mut reply = reply.clone();
                reply.parent = parent.clone().map(Box::new);
                open(reply);
            }
        });
    }
    branch.append(&list);

    if reply.thread.is_empty() {
        // Des réponses existent mais ne sont pas chargées (trop profondes) : ouvrir la réponse.
        if reply.replies > 0 {
            let more = gtk::Button::builder()
                .label(
                    ngettext("Voir la réponse", "Voir les {} réponses", reply.replies)
                        .replace("{}", &reply.replies.to_string()),
                )
                .halign(gtk::Align::Start)
                .css_classes(["flat", "thread-toggle"])
                .build();
            let (reply, parent, open) = (reply.clone(), parent, open.clone());
            more.connect_clicked(move |_| {
                let open = open.borrow().clone();
                if let Some(open) = open {
                    let mut reply = reply.clone();
                    reply.parent = parent.clone().map(Box::new);
                    open(reply);
                }
            });
            branch.append(&more);
        }
        return branch;
    }

    let total = descendants(reply) as u32;
    let shown_label = ngettext("Afficher la réponse", "Afficher les {} réponses", total)
        .replace("{}", &total.to_string());
    let (content, label) = crate::card::icon_label("pan-end-symbolic", &shown_label);
    content.set_halign(gtk::Align::Start);
    let icon = content.first_child().and_downcast::<gtk::Image>();
    let toggle = gtk::Button::builder()
        .child(&content)
        .halign(gtk::Align::Start)
        .css_classes(["flat", "thread-toggle"])
        .build();
    toggle.update_property(&[gtk::accessible::Property::Label(&shown_label)]);
    toggle.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    let children = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .build();
    if depth < MAX_INDENT {
        children.add_css_class("thread-branch");
    }
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .child(&children)
        .build();
    branch.append(&toggle);
    branch.append(&revealer);
    // Les cartes des réponses ne sont construites qu'au premier dépliage.
    let (reply, open) = (reply.clone(), open.clone());
    toggle.connect_clicked(move |toggle| {
        let expanded = !revealer.reveals_child();
        if expanded && children.first_child().is_none() {
            let me = summary(reply.clone());
            for child in &reply.thread {
                children.append(&reply_branch(child, Some(me.clone()), &open, depth + 1));
            }
        }
        revealer.set_reveal_child(expanded);
        let text = if expanded {
            gettext("Masquer les réponses")
        } else {
            shown_label.clone()
        };
        label.set_label(&text);
        if let Some(icon) = &icon {
            icon.set_icon_name(Some(if expanded {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
        }
        toggle.update_property(&[gtk::accessible::Property::Label(&text)]);
        toggle.update_state(&[gtk::accessible::State::Expanded(Some(expanded))]);
    });
    branch
}

/// Nombre de réponses sous une réponse, à tous les niveaux chargés.
fn descendants(post: &Post) -> usize {
    post.thread.iter().map(|child| 1 + descendants(child)).sum()
}
