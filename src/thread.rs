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
    /// Carte du post ouvert, ou bloc du fil d'origine, et la rangée à garder en vue.
    detail: RefCell<Option<gtk::Widget>>,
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

    /// Affiche un post. Les faux posts ont leurs réponses avec eux ; pour un post réel,
    /// `set_thread` met en forme la discussion une fois chargée.
    pub fn show(&self, post: Option<&Post>) {
        let Some(post) = post else {
            self.stack.set_visible_child_name("empty");
            return;
        };
        self.current.replace(Some(post.clone()));
        // Le post auquel il répond, connu tout de suite : premier parent, en attendant toute la
        // chaîne (un post réel la charge ; un post de démonstration s'en tient là).
        let mut shown = post.clone();
        let parent = shown.parent.take().map(|p| *p);
        if post.uri.is_some() {
            shown.thread.clear();
            self.render(&shown, parent.as_slice(), &[]);
            self.set_replies(None);
        } else {
            let replies = self.render(&shown, parent.as_slice(), &post.thread);
            self.set_replies(Some(Ok(&replies)));
        }
        self.stack.set_visible_child_name("thread");
    }

    /// La discussion chargée, ou l'erreur.
    pub fn set_thread(&self, thread: &Result<crate::api::Thread, crate::api::ApiError>) {
        let Some(post) = self.current.borrow().clone() else {
            return;
        };
        match thread {
            Ok(thread) => {
                let mut shown = post;
                shown.parent = None;
                let replies = self.render(&shown, &thread.ancestors, &thread.replies);
                self.set_replies(Some(Ok(&replies)));
                self.scroll_to_detail();
            }
            Err(error) => self.set_replies(Some(Err(&error.message))),
        }
    }

    /// Met en forme la discussion : les parents, le post ouvert (seul, ou dans le bloc du fil
    /// d'origine), puis la place des réponses. Rend les réponses à lister.
    fn render(&self, post: &Post, ancestors: &[Post], replies: &[Post]) -> Vec<Post> {
        while let Some(child) = self.content.first_child() {
            self.content.remove(&child);
        }
        let shape = shape(post, ancestors, replies);
        self.content.append(&self.ancestors);
        self.set_ancestors(&shape.ancestors);
        let above = shape.ancestors.last().cloned().map(summary);
        let (detail, focus): (gtk::Widget, gtk::Widget) = if shape.block.len() > 1 {
            let (block, focus) = thread_block(&shape, above, &self.open_reply);
            (block.upcast(), focus.upcast())
        } else {
            // La chaîne des parents s'affiche au-dessus, au lieu du rappel dans la carte.
            let mut shown = post.clone();
            shown.parent = None;
            let detail = crate::card::post_detail(&shown);
            (detail.clone().upcast(), detail.upcast())
        };
        self.content.append(&detail);
        self.detail.replace(Some(focus));
        self.content.append(&self.replies);
        shape.replies
    }

    /// Posts parents d'autres auteurs, du plus ancien au plus récent. Un clic en ouvre un.
    fn set_ancestors(&self, ancestors: &[Post]) {
        while let Some(child) = self.ancestors.first_child() {
            self.ancestors.remove(&child);
        }
        self.ancestors.set_visible(!ancestors.is_empty());
        let mut parent: Option<Post> = None;
        for ancestor in ancestors {
            self.ancestors
                .append(&reply_card(ancestor, parent.clone(), &self.open_reply));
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
                // Une liste à plat : chaque réponse en carte, avec « n réponses › » pour ouvrir
                // les siennes. On descend d'un niveau en ouvrant une réponse.
                let current = self.current.borrow().clone().map(summary);
                for reply in replies {
                    self.replies
                        .append(&reply_card(reply, current.clone(), &self.open_reply));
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

/// Discussion mise en forme autour d'un post ouvert.
#[derive(Debug, Default)]
struct Shape {
    /// Parents d'autres auteurs, au-dessus.
    ancestors: Vec<Post>,
    /// Fil d'origine : les posts que l'auteur enchaîne, du premier au dernier chargé. Le post
    /// ouvert y est à l'indice `opened` ; seul, le bloc n'a que lui.
    block: Vec<Post>,
    opened: usize,
    /// Réponses au post ouvert, hors suite du fil.
    replies: Vec<Post>,
}

/// Répartit la discussion : les derniers parents du même auteur et ses réponses à lui-même
/// forment avec le post ouvert le bloc du fil d'origine ; les autres parents restent au-dessus,
/// les autres réponses dessous.
fn shape(post: &Post, ancestors: &[Post], replies: &[Post]) -> Shape {
    let author = post.handle.as_str();
    let split = ancestors
        .iter()
        .rposition(|ancestor| ancestor.handle != author)
        .map_or(0, |i| i + 1);
    let mut block = ancestors[split..].to_vec();
    let opened = block.len();
    let mut me = post.clone();
    me.thread = replies.to_vec();
    block.push(me);
    let next = |children: &[Post]| children.iter().position(|reply| reply.handle == author);
    let first = next(replies);
    let listed = replies
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != first)
        .map(|(_, reply)| reply.clone())
        .collect();
    let mut children = replies.to_vec();
    let mut follow = first;
    while let Some(i) = follow {
        let segment = children[i].clone();
        children = segment.thread.clone();
        follow = next(&children);
        block.push(segment);
    }
    Shape {
        ancestors: ancestors[..split].to_vec(),
        block,
        opened,
        replies: listed,
    }
}

/// Nombre de réponses à ouvrir sous un post : ses réponses, moins la suite du fil quand elle
/// est affichée dans le bloc.
fn other_replies(post: &Post, continued: bool) -> u32 {
    let total = post.replies.max(post.thread.len() as u32);
    total.saturating_sub(u32::from(continued))
}

/// Lien « n réponses › » qui ouvre un post avec ses réponses.
fn replies_link(post: &Post, count: u32, parent: Option<Post>, open: &OpenReply) -> gtk::Button {
    let link = gtk::Button::builder()
        .label(ngettext("{} réponse ›", "{} réponses ›", count).replace("{}", &count.to_string()))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "replies-link"])
        .build();
    let (post, open) = (post.clone(), open.clone());
    link.connect_clicked(move |_| {
        let open = open.borrow().clone();
        if let Some(open) = open {
            let mut post = post.clone();
            post.parent = parent.clone().map(Box::new);
            open(post);
        }
    });
    link
}

/// Carte d'un post dans la discussion (parent ou réponse), avec « n réponses › » s'il en a ;
/// un clic (ou Entrée) l'ouvre. `parent` est le post auquel il répond.
fn reply_card(reply: &Post, parent: Option<Post>, open: &OpenReply) -> gtk::ListBox {
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["post-list", "thread-replies"])
        .build();
    let count = other_replies(reply, false);
    let link = (count > 0).then(|| replies_link(reply, count, parent.clone(), open));
    list.append(&row(&summary(reply.clone()), link.as_ref()));
    let (reply, open) = (reply.clone(), open.clone());
    list.connect_row_activated(move |_, _| {
        let open = open.borrow().clone();
        if let Some(open) = open {
            let mut reply = reply.clone();
            reply.parent = parent.clone().map(Box::new);
            open(reply);
        }
    });
    list
}

/// Rangée d'un post, avec un lien en bout de ses boutons.
fn row(post: &Post, link: Option<&gtk::Button>) -> gtk::ListBoxRow {
    let row = crate::post_list::post_row(post);
    if let Some(link) = link {
        let card = row.child().and_downcast::<gtk::Box>();
        if let Some(card) = card {
            crate::card::append_to_stats(&card, link);
        }
    }
    row
}

/// Bloc du fil d'origine : une seule carte, un post par rangée, séparés par un trait fin.
/// Chaque post porte « 2/3 » ; le post ouvert est marqué. Un clic sur un autre post l'ouvre ;
/// « n réponses › » ouvre un post avec ses réponses. Rend le bloc et la rangée du post ouvert.
fn thread_block(
    shape: &Shape,
    above: Option<Post>,
    open: &OpenReply,
) -> (gtk::ListBox, gtk::ListBoxRow) {
    let block = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "thread-block"])
        .build();
    block.update_property(&[gtk::accessible::Property::Label(&gettext("Fil d'origine"))]);
    let count = shape.block.len();
    let mut parent = above;
    let mut parents = Vec::new();
    let mut opened_row = None;
    for (index, segment) in shape.block.iter().enumerate() {
        let mut shown = summary(segment.clone());
        shown.time = format!("{} · {}/{}", segment.time, index + 1, count);
        let continued = index + 1 < count;
        // Les réponses du post ouvert sont listées sous le bloc.
        let others = other_replies(segment, continued);
        let link = (index != shape.opened && others > 0)
            .then(|| replies_link(segment, others, parent.clone(), open));
        let row = row(&shown, link.as_ref());
        if let Some(card) = row.child() {
            card.remove_css_class("card");
        }
        if index == shape.opened {
            row.add_css_class("opened");
            row.set_activatable(false);
            opened_row = Some(row.clone());
        }
        block.append(&row);
        parents.push(parent.clone());
        parent = Some(summary(segment.clone()));
    }
    let (segments, open) = (shape.block.clone(), open.clone());
    block.connect_row_activated(move |_, row| {
        let Ok(index) = usize::try_from(row.index()) else {
            return;
        };
        let open = open.borrow().clone();
        if let (Some(segment), Some(open)) = (segments.get(index), open) {
            let mut post = segment.clone();
            post.parent = parents.get(index).cloned().flatten().map(Box::new);
            open(post);
        }
    });
    let opened = opened_row.unwrap_or_else(|| block.row_at_index(0).expect("bloc non vide"));
    (block, opened)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(handle: &str, thread: Vec<Post>) -> Post {
        Post {
            handle: handle.into(),
            thread,
            ..crate::data::posts(crate::data::Feed::Following).remove(0)
        }
    }

    fn handles(posts: &[Post]) -> Vec<&str> {
        posts.iter().map(|p| p.handle.as_str()).collect()
    }

    #[test]
    fn the_author_thread_forms_one_block() {
        // a ouvre ; sa suite (a, puis a) forme le bloc ; b et c sont des réponses à plat.
        let replies = [
            post("b", vec![post("x", vec![])]),
            post("a", vec![post("c", vec![]), post("a", vec![])]),
        ];
        let s = shape(&post("a", vec![]), &[], &replies);
        assert_eq!(handles(&s.block), ["a", "a", "a"]);
        assert_eq!(s.opened, 0);
        assert_eq!(handles(&s.replies), ["b"]);
        assert!(s.ancestors.is_empty());
    }

    #[test]
    fn a_post_opened_in_the_middle_keeps_its_thread() {
        // Parents : z (autre auteur), puis a, a : le bloc commence au premier a.
        let ancestors = [post("z", vec![]), post("a", vec![]), post("a", vec![])];
        let s = shape(&post("a", vec![]), &ancestors, &[post("b", vec![])]);
        assert_eq!(handles(&s.ancestors), ["z"]);
        assert_eq!(handles(&s.block), ["a", "a", "a"]);
        assert_eq!(s.opened, 2);
        assert_eq!(handles(&s.replies), ["b"]);
    }

    #[test]
    fn links_count_the_other_replies() {
        let mut p = post("a", vec![post("a", vec![]), post("b", vec![])]);
        p.replies = 2;
        // La suite du fil est dans le bloc : une seule autre réponse.
        assert_eq!(other_replies(&p, true), 1);
        assert_eq!(other_replies(&p, false), 2);
    }
}
