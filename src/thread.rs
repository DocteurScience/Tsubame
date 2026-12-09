//! Vue d'une discussion : les posts parents (jusqu'au post d'origine), le post ouvert en
//! grand, puis ses réponses.
//!
//! La fenêtre en crée deux : une dans le volet à côté des colonnes, une dans
//! la page empilée (paliers étroits, volet masqué). Les deux montrent le même
//! post.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gettextrs::{gettext, ngettext};
use gtk::glib;

use crate::data::Post;

/// Rappel qui reçoit une réponse ouverte depuis la discussion.
type OpenReply = Rc<RefCell<Option<Rc<dyn Fn(Post)>>>>;

pub struct ThreadView {
    pub root: adw::ToolbarView,
    header: adw::HeaderBar,
    selector: gtk::Box,
    stack: gtk::Stack,
    scroll: gtk::ScrolledWindow,
    content: gtk::Box,
    /// Posts parents, du post d'origine au post auquel répond le post ouvert.
    ancestors: gtk::Box,
    /// Carte du post ouvert.
    detail: RefCell<Option<gtk::Box>>,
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
            scroll,
            content,
            ancestors: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .build(),
            detail: RefCell::default(),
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
        // Le post auquel il répond, connu tout de suite, en attendant toute la chaîne. Pour un
        // vrai post, la chaîne s'affiche au-dessus, au lieu du rappel dans la carte.
        self.content.append(&self.ancestors);
        let mut shown = post.clone();
        if post.uri.is_some() {
            let parent = shown.parent.take();
            self.set_ancestors(parent.as_deref().map(std::slice::from_ref).unwrap_or(&[]));
        } else {
            self.set_ancestors(&[]);
        }
        let detail = crate::card::post_detail(&shown);
        self.content.append(&detail);
        self.detail.replace(Some(detail));
        self.content.append(&self.replies);
        if post.uri.is_some() {
            self.set_replies(None);
        } else {
            self.set_replies(Some(Ok(&post.thread)));
        }
        self.stack.set_visible_child_name("thread");
    }

    /// La discussion chargée : les parents au-dessus, les réponses dessous, ou l'erreur.
    pub fn set_thread(&self, thread: &Result<crate::api::Thread, crate::api::ApiError>) {
        match thread {
            Ok(thread) => {
                let added = !thread.ancestors.is_empty();
                self.set_ancestors(&thread.ancestors);
                self.set_replies(Some(Ok(&thread.replies)));
                if added {
                    self.scroll_to_detail();
                }
            }
            Err(error) => self.set_replies(Some(Err(&error.message))),
        }
    }

    /// Posts parents, du plus ancien au plus récent. Un clic en ouvre un.
    fn set_ancestors(&self, ancestors: &[Post]) {
        while let Some(child) = self.ancestors.first_child() {
            self.ancestors.remove(&child);
        }
        self.ancestors.set_visible(!ancestors.is_empty());
        let mut parent: Option<Post> = None;
        for ancestor in ancestors {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["post-list", "thread-ancestor"])
                .build();
            list.append(&crate::post_list::post_row(&summary(ancestor.clone())));
            let (post, above, open) = (ancestor.clone(), parent.clone(), self.open_reply.clone());
            list.connect_row_activated(move |_, _| {
                let open = open.borrow().clone();
                if let Some(open) = open {
                    let mut post = summary(post.clone());
                    post.parent = above.clone().map(Box::new);
                    open(post);
                }
            });
            self.ancestors.append(&list);
            parent = Some(summary(ancestor.clone()));
        }
    }

    /// Fait défiler jusqu'au post ouvert, une fois les parents placés au-dessus.
    fn scroll_to_detail(&self) {
        let (scroll, detail, content) = (
            self.scroll.downgrade(),
            self.detail.borrow().as_ref().map(|d| d.downgrade()),
            self.content.downgrade(),
        );
        glib::idle_add_local_once(move || {
            let (Some(scroll), Some(detail), Some(content)) = (
                scroll.upgrade(),
                detail.and_then(|d| d.upgrade()),
                content.upgrade(),
            ) else {
                return;
            };
            if let Some(point) =
                detail.compute_point(&content, &gtk::graphene::Point::new(0.0, 0.0))
            {
                scroll
                    .vadjustment()
                    .set_value(f64::from(point.y()).max(0.0));
            }
        });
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
                let author = current
                    .as_ref()
                    .map(|p| p.handle.clone())
                    .unwrap_or_default();
                for reply in ordered(replies, &author) {
                    self.replies
                        .append(&reply_chain(reply, current.clone(), &self.open_reply, 0));
                }
            }
        }
    }
}

/// Post réduit à lui-même, pour le rappel au-dessus d'une réponse ouverte.
fn summary(mut post: Post) -> Post {
    post.thread.clear();
    post.parent = None;
    post
}

/// Réponse qui continue la conversation sous `post`, sans décalage : la seule réponse, ou
/// celle de son auteur quand il se répond à lui-même. `None` quand plusieurs personnes
/// répondent : ce sont alors des branches à déplier.
fn continuation(post: &Post) -> Option<usize> {
    match post.thread.len() {
        0 => None,
        1 => Some(0),
        _ => post
            .thread
            .iter()
            .position(|reply| reply.handle == post.handle),
    }
}

/// Réponses directes au post ouvert : celles de son auteur d'abord (la suite de son fil),
/// puis les autres dans l'ordre de Bluesky.
fn ordered<'a>(replies: &'a [Post], author: &str) -> Vec<&'a Post> {
    let (mut own, others): (Vec<&Post>, Vec<&Post>) =
        replies.iter().partition(|reply| reply.handle == author);
    own.extend(others);
    own
}

/// Carte d'une réponse dans la discussion ; un clic (ou Entrée) l'ouvre. `parent` est le post
/// auquel elle répond.
fn reply_card(reply: &Post, parent: Option<Post>, open: &OpenReply) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["post-list", "thread-replies"])
        .build();
    list.append(&crate::post_list::post_row(reply));
    let (reply, open) = (reply.clone(), open.clone());
    list.connect_row_activated(move |_, _| {
        let open = open.borrow().clone();
        if let Some(open) = open {
            let mut reply = summary(reply.clone());
            reply.parent = parent.clone().map(Box::new);
            open(reply);
        }
    });
    list
}

/// Trait vertical entre deux cartes d'une même conversation, au niveau des avatars.
fn connector() -> gtk::Box {
    gtk::Box::builder()
        .css_classes(["reply-connector"])
        .accessible_role(gtk::AccessibleRole::Presentation)
        .build()
}

/// Une conversation à partir d'une réponse : les cartes s'enchaînent, reliées par un trait,
/// tant que chacune n'a qu'une suite (ou la suite de son propre auteur). Quand plusieurs
/// personnes répondent, « Afficher les n réponses » déplie ces branches, décalées d'un seul
/// cran (`depth` 0) ; plus loin, elles ne se décalent plus. Au-delà de ce qui est chargé,
/// « Voir les n réponses » ouvre la réponse.
fn reply_chain(start: &Post, parent: Option<Post>, open: &OpenReply, depth: usize) -> gtk::Box {
    let chain = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .build();
    let mut current = start.clone();
    let mut above = parent;
    loop {
        chain.append(&reply_card(&current, above.clone(), open));
        let me = summary(current.clone());
        let next = continuation(&current);
        let branches: Vec<Post> = current
            .thread
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != next)
            .map(|(_, reply)| reply.clone())
            .collect();
        if current.thread.is_empty() && current.replies > 0 {
            chain.append(&open_more(&current, above.clone(), open));
        }
        if !branches.is_empty() {
            chain.append(&branches_toggle(branches, &me, open, depth, next.is_some()));
        }
        let Some(next) = next else {
            break;
        };
        chain.append(&connector());
        above = Some(me);
        current = current.thread[next].clone();
    }
    chain
}

/// « Voir les n réponses » : des réponses existent mais ne sont pas chargées (trop
/// profondes) ; le bouton ouvre la réponse.
fn open_more(reply: &Post, parent: Option<Post>, open: &OpenReply) -> gtk::Button {
    let more = gtk::Button::builder()
        .label(
            ngettext("Voir la réponse", "Voir les {} réponses", reply.replies)
                .replace("{}", &reply.replies.to_string()),
        )
        .halign(gtk::Align::Start)
        .css_classes(["flat", "thread-toggle"])
        .build();
    let (reply, open) = (reply.clone(), open.clone());
    more.connect_clicked(move |_| {
        let open = open.borrow().clone();
        if let Some(open) = open {
            let mut reply = summary(reply.clone());
            reply.parent = parent.clone().map(Box::new);
            open(reply);
        }
    });
    more
}

/// Branches repliées sous une réponse : « Afficher les n réponses » (ou « n autres réponses »
/// quand la conversation continue dessous). Construites au premier dépliage.
fn branches_toggle(
    branches: Vec<Post>,
    parent: &Post,
    open: &OpenReply,
    depth: usize,
    others: bool,
) -> gtk::Box {
    let total = branches.iter().map(|b| 1 + descendants(b)).sum::<usize>() as u32;
    let shown_label = if others {
        ngettext(
            "Afficher une autre réponse",
            "Afficher {} autres réponses",
            total,
        )
    } else {
        ngettext("Afficher la réponse", "Afficher les {} réponses", total)
    }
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
        .spacing(12)
        .build();
    // Un seul cran de décalage : plus loin, les branches restent alignées.
    if depth == 0 {
        children.add_css_class("thread-branch");
    }
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .child(&children)
        .build();
    let section = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    section.append(&toggle);
    section.append(&revealer);
    let (parent, open) = (parent.clone(), open.clone());
    toggle.connect_clicked(move |toggle| {
        let expanded = !revealer.reveals_child();
        if expanded && children.first_child().is_none() {
            for branch in &branches {
                children.append(&reply_chain(branch, Some(parent.clone()), &open, depth + 1));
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
    section
}

/// Nombre de réponses sous une réponse, à tous les niveaux chargés.
fn descendants(post: &Post) -> usize {
    post.thread.iter().map(|child| 1 + descendants(child)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(handle: &str, thread: Vec<Post>) -> Post {
        Post {
            handle: handle.into(),
            thread,
            ..crate::data::posts(crate::data::Feed::Following).remove(0)
        }
    }

    #[test]
    fn conversations_continue_without_branching() {
        // Une seule suite : la conversation continue.
        assert_eq!(continuation(&reply("a", vec![reply("b", vec![])])), Some(0));
        // L'auteur qui se répond : sa suite continue, les autres sont des branches.
        let post = reply("a", vec![reply("b", vec![]), reply("a", vec![])]);
        assert_eq!(continuation(&post), Some(1));
        // Plusieurs personnes : des branches à déplier.
        let post = reply("a", vec![reply("b", vec![]), reply("c", vec![])]);
        assert_eq!(continuation(&post), None);
        assert_eq!(continuation(&reply("a", vec![])), None);
    }

    #[test]
    fn the_author_comes_first() {
        let replies = [reply("b", vec![]), reply("a", vec![]), reply("c", vec![])];
        let handles: Vec<&str> = ordered(&replies, "a")
            .iter()
            .map(|p| p.handle.as_str())
            .collect();
        assert_eq!(handles, ["a", "b", "c"]);
    }
}
