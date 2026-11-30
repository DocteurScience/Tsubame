//! Boîte de rédaction : nouveau post ou réponse (maquette
//! `docs/mockups/source/Compose.dc.html`).
//!
//! Texte, langue, compteur de caractères, images, réponse, citation,
//! réglages de réponse, brouillons. Les liens, mots-dièse et mentions
//! deviennent des facettes à la publication.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gettextrs::{gettext, ngettext, pgettext};
use gtk::{gdk, gio, glib};

use crate::api::{self, NewImage, NewPost};
use crate::auth::Session;
use crate::data::{Post, StrongRef};
use crate::drafts::{self, Draft};
use crate::photo;
use crate::richtext::{MAX_GRAPHEMES, grapheme_count};
use crate::runtime::runtime;

/// Aperçu du lien en cours : le lien vu dans le texte, son aperçu une fois
/// lu, et les liens dont l'aperçu a été retiré.
#[derive(Default)]
struct LinkState {
    current: RefCell<Option<String>>,
    preview: RefCell<Option<api::NewLink>>,
    dismissed: RefCell<std::collections::HashSet<String>>,
    generation: Cell<u64>,
}

/// Affiche la carte du lien (avec « Retirer l'aperçu »), « Aperçu du
/// lien… » pendant la lecture, ou rien.
fn show_link(
    link_box: &gtk::Box,
    state: &Rc<LinkState>,
    update: &Rc<dyn Fn()>,
    link: Option<&api::NewLink>,
    loading: bool,
) {
    while let Some(child) = link_box.first_child() {
        link_box.remove(&child);
    }
    if loading {
        let row = gtk::Box::builder()
            .spacing(8)
            .css_classes(["dim-label"])
            .build();
        row.append(&gtk::Spinner::builder().spinning(true).build());
        row.append(&gtk::Label::new(Some(&gettext("Aperçu du lien…"))));
        link_box.append(&row);
    } else if let Some(link) = link {
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["link-card"])
            .build();
        if let Some(texture) = link
            .thumb
            .as_ref()
            .and_then(|thumb| gdk::Texture::from_bytes(&glib::Bytes::from(&thumb.bytes)).ok())
        {
            card.append(
                &gtk::Picture::builder()
                    .paintable(&texture)
                    .content_fit(gtk::ContentFit::Cover)
                    .can_shrink(true)
                    .height_request(120)
                    .build(),
            );
        }
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(8)
            .margin_bottom(10)
            .margin_start(10)
            .margin_end(10)
            .build();
        let domain = crate::data::Link {
            uri: link.uri.clone(),
            ..Default::default()
        }
        .domain();
        for (value, classes, lines) in [
            (domain.as_str(), &["dim-label", "caption"][..], 1),
            (link.title.as_str(), &["heading"][..], 2),
            (link.description.as_str(), &["dim-label"][..], 2),
        ] {
            if value.trim().is_empty() {
                continue;
            }
            text.append(
                &gtk::Label::builder()
                    .label(value.trim())
                    .xalign(0.0)
                    .wrap(true)
                    .lines(lines)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .css_classes(classes.to_vec())
                    .build(),
            );
        }
        card.append(&text);
        let remove = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(gettext("Retirer l'aperçu du lien"))
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(6)
            .margin_end(6)
            .css_classes(["circular", "osd"])
            .build();
        remove.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Retirer l'aperçu du lien",
        ))]);
        let overlay = gtk::Overlay::builder().child(&card).build();
        overlay.add_overlay(&remove);
        let (weak_box, state, update) = (link_box.downgrade(), state.clone(), update.clone());
        remove.connect_clicked(move |_| {
            if let Some(uri) = state.current.borrow().clone() {
                state.dismissed.borrow_mut().insert(uri);
            }
            state.preview.replace(None);
            state.generation.set(state.generation.get() + 1);
            if let Some(link_box) = weak_box.upgrade() {
                show_link(&link_box, &state, &update, None, false);
            }
        });
        link_box.append(&overlay);
    }
    update();
}

/// Étiquettes qu'on peut mettre soi-même sur ses images. La première,
/// vide, n'en met aucune.
const SELF_LABELS: [&str; 5] = ["", "sexual", "nudity", "porn", "graphic-media"];

fn self_label_title(value: &str) -> String {
    match value {
        "sexual" => gettext("Contenu sexuel suggestif"),
        "nudity" => gettext("Nudité non sexuelle"),
        "porn" => gettext("Pornographie"),
        "graphic-media" => gettext("Violence graphique"),
        _ => gettext("Aucune étiquette"),
    }
}

fn set_label_button(button: &gtk::MenuButton, chosen: Option<&str>) {
    let title = self_label_title(chosen.unwrap_or_default());
    let name = gettext("Étiquette de contenu : {}").replace("{}", &title);
    button.set_tooltip_text(Some(&name));
    button.update_property(&[gtk::accessible::Property::Label(&name)]);
    if chosen.is_some() {
        button.add_css_class("accent");
    } else {
        button.remove_css_class("accent");
    }
}

/// Retient `view` comme dernière zone de texte focalisée.
fn track_focus(view: &gtk::TextView, last: &Rc<RefCell<glib::WeakRef<gtk::TextView>>>) {
    let focus = gtk::EventControllerFocus::new();
    let (last, weak) = (last.clone(), view.downgrade());
    focus.connect_enter(move |_| {
        last.replace(weak.clone());
    });
    view.add_controller(focus);
}

/// Ajoute une case au menu « Qui peut répondre » : nom d'action, choix.
type AddReplyChoice = Rc<dyn Fn(&str, api::ReplyChoice)>;

/// Posts ajoutés au fil, au plus, après le premier.
const MAX_FOLLOWUPS: usize = 9;

/// Post suivant du fil : sa ligne, son texte, son compteur et ses images.
struct Followup {
    row: gtk::Box,
    view: gtk::TextView,
    counter: gtk::Label,
    attachments: Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: gtk::Box,
    add_image: gtk::Button,
}

impl Followup {
    fn text(&self) -> String {
        let buffer = self.view.buffer();
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .to_string()
    }
}

/// Langues proposées, sous leur propre nom.
pub const LANGUAGES: [(&str, &str); 22] = [
    ("fr", "Français"),
    ("en", "English"),
    ("es", "Español"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("nl", "Nederlands"),
    ("ca", "Català"),
    ("br", "Brezhoneg"),
    ("eu", "Euskara"),
    ("oc", "Occitan"),
    ("pl", "Polski"),
    ("sv", "Svenska"),
    ("fi", "Suomi"),
    ("tr", "Türkçe"),
    ("uk", "Українська"),
    ("ru", "Русский"),
    ("ar", "العربية"),
    ("hi", "हिन्दी"),
    ("zh", "中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

/// Langue proposée : celle choisie dans les préférences, sinon celle du
/// système, sinon le français.
fn default_language() -> &'static str {
    let chosen = crate::settings::settings().string("post-language");
    if let Some((code, _)) = LANGUAGES.iter().find(|(c, _)| *c == chosen.as_str()) {
        return code;
    }
    glib::language_names()
        .iter()
        .filter_map(|name| name.split(['_', '.', '@']).next().map(str::to_owned))
        .find_map(|code| LANGUAGES.iter().find(|(c, _)| *c == code).map(|(c, _)| *c))
        .unwrap_or("fr")
}

fn language_name(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, name)| *name)
        .unwrap_or("Français")
}

/// Nombre de caractères, `Err` si le post ne peut pas être publié : vide
/// (ni texte ni image) ou trop long.
pub fn validate(text: &str, images: usize) -> Result<usize, usize> {
    let count = grapheme_count(text);
    if (text.trim().is_empty() && images == 0) || count > MAX_GRAPHEMES {
        Err(count)
    } else {
        Ok(count)
    }
}

/// Ouvre la boîte de rédaction. `on_published` reçoit l'adresse du post
/// auquel on a répondu, le cas échéant.
pub fn present(
    parent: &impl IsA<gtk::Widget>,
    toasts: &adw::ToastOverlay,
    session: Option<Arc<Session>>,
    reply_to: Option<Post>,
    quote: Option<Post>,
    on_published: impl Fn(Option<String>) + 'static,
) {
    let replying = reply_to.is_some();
    let quoting = usize::from(quote.is_some());
    let dialog = adw::Dialog::builder()
        .title(if replying {
            gettext("Répondre")
        } else if quoting > 0 {
            pgettext("titre de la boîte de rédaction", "Citer")
        } else {
            gettext("Nouveau post")
        })
        .content_width(560)
        .content_height(400)
        .build();

    // En-tête : Annuler, titre, Publier.
    let cancel = gtk::Button::with_label(&gettext("Annuler"));
    let publish = gtk::Button::builder()
        .label(gettext("Publier"))
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&publish);

    // Brouillons (nouveau post seulement) : bouton visible tant que le
    // texte est vide.
    let can_draft = reply_to.is_none() && quote.is_none();
    let saved_drafts = Rc::new(RefCell::new(if can_draft {
        drafts::load()
    } else {
        Vec::new()
    }));
    let draft_id: Rc<RefCell<Option<String>>> = Rc::default();
    let drafts_list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .width_request(320)
        .css_classes(["boxed-list"])
        .build();
    drafts_list.update_property(&[gtk::accessible::Property::Label(&gettext("Brouillons"))]);
    let drafts_popover = gtk::Popover::builder()
        .child(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .propagate_natural_width(true)
                .max_content_height(360)
                .child(&drafts_list)
                .build(),
        )
        .build();
    let drafts_button = gtk::MenuButton::builder()
        .label(gettext("Brouillons"))
        .popover(&drafts_popover)
        .visible(false)
        .build();
    header.pack_start(&drafts_button);

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();

    // Post auquel on répond, ou post cité, en rappel.
    let reminder = reply_to
        .as_ref()
        .map(|post| (post, gettext("En réponse à {}")))
        .or_else(|| quote.as_ref().map(|post| (post, gettext("Citation de {}"))));
    if let Some((post, title)) = reminder {
        let quoted = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .css_classes(["card", "compose-quote"])
            .build();
        quoted.append(
            &gtk::Label::builder()
                .label(title.replace("{}", &post.name))
                .xalign(0.0)
                .css_classes(["caption-heading", "dim-label"])
                .build(),
        );
        quoted.append(
            &gtk::Label::builder()
                .label(&post.text)
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(gtk::pango::WrapMode::WordChar)
                .lines(3)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes(["dim-label"])
                .build(),
        );
        content.append(&quoted);
    }

    // Zone de texte, avec une indication tant qu'elle est vide.
    let author = session
        .as_ref()
        .map(|s| s.account.handle.clone())
        .unwrap_or_default();
    // Décoratif : le compte est déjà nommé dans la fenêtre.
    let avatar = adw::Avatar::builder()
        .size(40)
        .accessible_role(gtk::AccessibleRole::Presentation)
        .text(&author)
        .show_initials(true)
        .valign(gtk::Align::Start)
        .build();
    let text = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .hexpand(true)
        .vexpand(true)
        .top_margin(8)
        .css_classes(["compose-text"])
        .build();
    let placeholder_text = if replying {
        gettext("Votre réponse")
    } else {
        gettext("Quoi de neuf ?")
    };
    text.update_property(&[gtk::accessible::Property::Label(&placeholder_text)]);
    let placeholder = gtk::Label::builder()
        .label(&placeholder_text)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Start)
        .margin_top(8)
        .can_target(false)
        .css_classes(["dim-label"])
        .build();
    crate::mentions::attach(&text, session.clone());
    // Zone de texte qui a eu le focus en dernier (premier post ou post
    // suivant du fil) : l'émoji y va.
    let last_text: Rc<RefCell<glib::WeakRef<gtk::TextView>>> =
        Rc::new(RefCell::new(text.downgrade()));
    track_focus(&text, &last_text);
    let editor = gtk::Overlay::builder().child(&text).build();
    editor.add_overlay(&placeholder);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&avatar);
    row.append(&editor);
    content.append(&row);

    let error = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Alert)
        .css_classes(["error"])
        .build();
    content.append(&error);

    // Images jointes : vignettes et rappel du texte alternatif.
    let attachments: Rc<RefCell<Vec<Rc<Attachment>>>> = Rc::default();
    let tiles = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .spacing(8)
        .build();
    let images_area = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_start(50)
        .visible(false)
        .build();
    images_area.append(&tiles);
    images_area.append(
        &gtk::Label::builder()
            .label(gettext(
                "Décrivez chaque image ou vidéo pour les personnes qui utilisent un lecteur d'écran.",
            ))
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build(),
    );
    content.insert_child_after(&images_area, Some(&row));

    // Fil : posts suivants (texte et images), publiés en réponses
    // successives.
    let thread_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    let add_to_thread = gtk::Button::builder()
        .child(
            &adw::ButtonContent::builder()
                .icon_name("list-add-symbolic")
                .label(gettext("Ajouter un post au fil"))
                .build(),
        )
        .halign(gtk::Align::Start)
        .css_classes(["flat", "compose-add-thread"])
        .build();
    thread_box.append(&add_to_thread);
    content.insert_child_after(&thread_box, Some(&images_area));
    let followups: Rc<RefCell<Vec<Followup>>> = Rc::default();

    // Aperçu du premier lien du texte (sans images jointes).
    let link_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .visible(false)
        .build();
    content.insert_child_after(&link_box, Some(&images_area));
    let link_state = Rc::new(LinkState::default());

    // Barre du bas : langue, compteur.
    let language = Rc::new(Cell::new(default_language()));
    let language_menu = gio::Menu::new();
    for (code, name) in LANGUAGES {
        language_menu.append(Some(name), Some(&format!("compose.language::{code}")));
    }
    // Les étiquettes du bas se raccourcissent (« Fran… ») en palier mobile,
    // pour laisser la place au compteur.
    let language_content = adw::ButtonContent::builder()
        .can_shrink(true)
        .icon_name("preferences-desktop-locale-symbolic")
        .label(language_name(language.get()))
        .build();
    let language_button = gtk::MenuButton::builder()
        .child(&language_content)
        .menu_model(&language_menu)
        .tooltip_text(gettext("Langue du post"))
        .css_classes(["flat"])
        .build();
    let counter = gtk::Label::builder()
        .label(format!("0 / {MAX_GRAPHEMES}"))
        .hexpand(true)
        .xalign(1.0)
        .css_classes(["dim-label", "numeric"])
        .build();
    let bottom = gtk::Box::builder()
        .orientation(gtk::Orientation::Horizontal)
        .css_classes(["compose-bar"])
        .spacing(6)
        .margin_start(6)
        .margin_end(12)
        .margin_top(6)
        .margin_bottom(6)
        .build();
    let add_image = gtk::Button::builder()
        .icon_name("image-x-generic-symbolic")
        .tooltip_text(gettext("Ajouter des images ou une vidéo"))
        .css_classes(["flat"])
        .build();
    add_image.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Ajouter des images ou une vidéo",
    ))]);
    // Qui peut répondre, et citations : pour un nouveau post seulement (une
    // réponse suit les réglages du début de la discussion).
    let reply_rule: Rc<RefCell<api::ReplyRule>> = Rc::default();
    let no_quotes = Rc::new(Cell::new(false));
    let gate_menu = gio::Menu::new();
    let rules = gio::Menu::new();
    // Choix combinables : une case par groupe, et mes listes ensuite.
    for (title, action) in [
        (gettext("Tout le monde"), "compose.reply-everyone"),
        (
            gettext("Comptes que vous suivez"),
            "compose.reply-following",
        ),
        (gettext("Vos abonnés"), "compose.reply-followers"),
        (gettext("Comptes mentionnés"), "compose.reply-mentioned"),
        (gettext("Personne"), "compose.reply-nobody"),
    ] {
        rules.append(Some(&title), Some(action));
    }
    gate_menu.append_section(Some(&gettext("Qui peut répondre")), &rules);
    let list_rules = gio::Menu::new();
    let quotes_section = gio::Menu::new();
    quotes_section.append(
        Some(&gettext("Autoriser les citations")),
        Some("compose.quotes"),
    );
    gate_menu.append_section(None, &quotes_section);
    let gate_content = adw::ButtonContent::builder()
        .can_shrink(true)
        .icon_name("mail-reply-sender-symbolic")
        .label(api::ReplyRule::default().title())
        .build();
    let gate_button = gtk::MenuButton::builder()
        .child(&gate_content)
        .menu_model(&gate_menu)
        .tooltip_text(gettext("Qui peut répondre et citer"))
        .css_classes(["flat"])
        .visible(!replying)
        .build();
    gate_button.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Qui peut répondre et citer",
    ))]);
    // Émojis : le sélecteur de GTK, dans la zone de texte qui avait le focus.
    let emoji = gtk::Button::builder()
        .icon_name("face-smile-symbolic")
        .tooltip_text(gettext("Insérer un émoji"))
        .css_classes(["flat"])
        .build();
    emoji.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Insérer un émoji",
    ))]);
    bottom.append(&add_image);
    bottom.append(&emoji);
    bottom.append(&language_button);
    bottom.append(&gate_button);
    // Étiquette de contenu des images (nudité, contenu sexuel, violence) :
    // visible seulement avec des images.
    let self_label: Rc<RefCell<Option<&'static str>>> = Rc::default();
    let label_menu = gio::Menu::new();
    for value in SELF_LABELS {
        label_menu.append(
            Some(&self_label_title(value)),
            Some(&format!("compose.self-label::{value}")),
        );
    }
    let label_button = gtk::MenuButton::builder()
        .icon_name("dialog-warning-symbolic")
        .menu_model(&label_menu)
        .css_classes(["flat"])
        .visible(false)
        .build();
    set_label_button(&label_button, None);
    bottom.append(&label_button);
    bottom.append(&counter);

    let view = adw::ToolbarView::builder()
        .content(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .child(&content)
                .build(),
        )
        .build();
    view.add_top_bar(&header);
    view.add_bottom_bar(&bottom);
    dialog.set_child(Some(&view));

    // Action à état pour la langue, que le menu reflète.
    let actions = gio::SimpleActionGroup::new();
    let language_action = gio::SimpleAction::new_stateful(
        "language",
        Some(glib::VariantTy::STRING),
        &language.get().to_variant(),
    );
    {
        let language = language.clone();
        let language_content = language_content.clone();
        language_action.connect_change_state(move |action, value| {
            let Some(code) = value.and_then(|v| v.str()) else {
                return;
            };
            if let Some((code, name)) = LANGUAGES.iter().find(|(c, _)| *c == code) {
                language.set(code);
                language_content.set_label(name);
                action.set_state(&code.to_variant());
            }
        });
    }
    actions.add_action(&language_action);
    // Une action à état booléen par choix ; chaque changement recalcule
    // toutes les cases et le libellé du bouton.
    let reply_actions: Rc<RefCell<Vec<(api::ReplyChoice, gio::SimpleAction)>>> = Rc::default();
    let add_reply_choice: AddReplyChoice = {
        let (actions, reply_actions, reply_rule, gate_content) = (
            actions.clone(),
            reply_actions.clone(),
            reply_rule.clone(),
            gate_content.clone(),
        );
        Rc::new(move |name: &str, choice: api::ReplyChoice| {
            let action = gio::SimpleAction::new_stateful(
                name,
                None,
                &reply_rule.borrow().has(&choice).to_variant(),
            );
            let (registered, reply_rule, gate_content, choice_for) = (
                reply_actions.clone(),
                reply_rule.clone(),
                gate_content.clone(),
                choice.clone(),
            );
            action.connect_activate(move |_, _| {
                let next = reply_rule.borrow().toggle(&choice_for);
                for (choice, action) in registered.borrow().iter() {
                    action.set_state(&next.has(choice).to_variant());
                }
                gate_content.set_label(&next.title());
                reply_rule.replace(next);
            });
            actions.add_action(&action);
            reply_actions.borrow_mut().push((choice, action));
        })
    };
    for (name, choice) in [
        ("reply-everyone", api::ReplyChoice::Everyone),
        ("reply-following", api::ReplyChoice::Following),
        ("reply-followers", api::ReplyChoice::Followers),
        ("reply-mentioned", api::ReplyChoice::Mentioned),
        ("reply-nobody", api::ReplyChoice::Nobody),
    ] {
        add_reply_choice(name, choice);
    }
    // Mes listes de comptes (pas celles de modération).
    if let (Some(session), false) = (session.clone(), replying) {
        let me = session.account.did.clone();
        let task = runtime().spawn(api::lists(session, me));
        let (list_rules, add_reply_choice, gate_menu) = (
            list_rules.clone(),
            add_reply_choice.clone(),
            gate_menu.clone(),
        );
        glib::spawn_future_local(async move {
            let Ok(Ok(lists)) = task.await else { return };
            let lists: Vec<_> = lists.into_iter().filter(|l| !l.moderation).collect();
            if lists.is_empty() {
                return;
            }
            // Section ajoutée seulement s'il y a des listes, après les
            // groupes.
            gate_menu.insert_section(1, Some(&gettext("Membres d'une liste")), &list_rules);
            for (i, list) in lists.iter().enumerate() {
                let name = format!("reply-list-{i}");
                add_reply_choice(&name, api::ReplyChoice::List(list.uri.clone()));
                list_rules.append(Some(&list.name), Some(&format!("compose.{name}")));
            }
        });
    }
    let quotes_action = gio::SimpleAction::new_stateful("quotes", None, &true.to_variant());
    {
        let no_quotes = no_quotes.clone();
        quotes_action.connect_activate(move |action, _| {
            let allowed = !action.state().and_then(|s| s.get::<bool>()).unwrap_or(true);
            action.set_state(&allowed.to_variant());
            no_quotes.set(!allowed);
        });
    }
    actions.add_action(&quotes_action);
    let label_action = gio::SimpleAction::new_stateful(
        "self-label",
        Some(glib::VariantTy::STRING),
        &"".to_variant(),
    );
    {
        let (self_label, label_button) = (self_label.clone(), label_button.clone());
        label_action.connect_change_state(move |action, value| {
            let Some(value) = value.and_then(|v| v.str()) else {
                return;
            };
            let chosen = SELF_LABELS
                .iter()
                .find(|v| **v == value)
                .copied()
                .filter(|v| !v.is_empty());
            self_label.replace(chosen);
            set_label_button(&label_button, chosen);
            action.set_state(&value.to_variant());
        });
    }
    actions.add_action(&label_action);
    dialog.insert_action_group("compose", Some(&actions));

    // Compteur et validité, à chaque frappe. Un texte en cours empêche de
    // fermer sans confirmation.
    let busy = Rc::new(Cell::new(false));
    let update: Rc<dyn Fn()> = {
        let (
            publish,
            counter,
            placeholder,
            dialog,
            busy,
            text,
            attachments,
            add_image,
            images_area,
            drafts_button,
            saved_drafts,
            followups,
            add_to_thread,
            link_box,
        ) = (
            publish.clone(),
            counter.clone(),
            placeholder.clone(),
            dialog.clone(),
            busy.clone(),
            text.clone(),
            attachments.clone(),
            add_image.clone(),
            images_area.clone(),
            drafts_button.clone(),
            saved_drafts.clone(),
            followups.clone(),
            add_to_thread.clone(),
            link_box.clone(),
        );
        let label_button = label_button.clone();
        Rc::new(move || {
            let buffer = text.buffer();
            let value = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let images = attachments.borrow().len();
            images_area.set_visible(images > 0);
            // Les images passent avant la carte du lien.
            link_box.set_visible(images == 0 && link_box.first_child().is_some());
            add_image.set_sensitive(images < MAX_IMAGES && !has_video(&attachments) && !busy.get());
            // Une citation suffit, sans texte ni image.
            let result = validate(&value, images + quoting);
            let count = match result {
                Ok(n) | Err(n) => n,
            };
            counter.set_label(&format!("{count} / {MAX_GRAPHEMES}"));
            if count > MAX_GRAPHEMES {
                counter.add_css_class("error");
                counter.remove_css_class("dim-label");
            } else {
                counter.remove_css_class("error");
                counter.add_css_class("dim-label");
            }
            placeholder.set_visible(value.is_empty());
            // Posts suivants : chacun non vide et sous la limite.
            let mut thread_ok = true;
            let mut thread_empty = true;
            for followup in followups.borrow().iter() {
                let value = followup.text();
                let count = grapheme_count(&value);
                let pictures = followup.attachments.borrow().len();
                followup.tiles.set_visible(pictures > 0);
                followup.add_image.set_sensitive(
                    pictures < MAX_IMAGES && !has_video(&followup.attachments) && !busy.get(),
                );
                followup
                    .counter
                    .set_label(&format!("{count} / {MAX_GRAPHEMES}"));
                let bad = validate(&value, pictures).is_err();
                if count > MAX_GRAPHEMES {
                    followup.counter.add_css_class("error");
                } else {
                    followup.counter.remove_css_class("error");
                }
                thread_ok &= !bad;
                thread_empty &= value.trim().is_empty() && pictures == 0;
            }
            add_to_thread.set_sensitive(followups.borrow().len() < MAX_FOLLOWUPS && !busy.get());
            // L'étiquette vaut pour les images de tous les posts du fil.
            label_button.set_visible(
                images > 0
                    || followups
                        .borrow()
                        .iter()
                        .any(|f| !f.attachments.borrow().is_empty()),
            );
            drafts_button
                .set_visible(value.is_empty() && can_draft && !saved_drafts.borrow().is_empty());
            publish.set_sensitive(result.is_ok() && thread_ok && !busy.get());
            dialog.set_can_close(value.trim().is_empty() && images == 0 && thread_empty);
        })
    };
    {
        let update = update.clone();
        text.buffer().connect_changed(move |_| update());
    }

    // Débordement d'un post vers le suivant : défini plus bas, appelé par chaque post.
    let spill_cell: SpillCell = Rc::default();
    let watch_overflow = {
        let spill_cell = spill_cell.clone();
        move |view: &gtk::TextView| {
            let (weak, spill_cell) = (view.downgrade(), spill_cell.clone());
            view.buffer().connect_changed(move |_| {
                let (weak, spill_cell) = (weak.clone(), spill_cell.clone());
                // Après le signal : le texte ne se modifie pas pendant sa propre insertion.
                glib::idle_add_local_once(move || {
                    let spill = spill_cell.borrow().clone();
                    if let (Some(view), Some(spill)) = (weak.upgrade(), spill) {
                        spill(&view);
                    }
                });
            });
        }
    };

    // Ajouter un post au fil (vide, ou avec le texte d'un brouillon).
    let add_followup: Rc<dyn Fn(&str)> = {
        let watch_overflow = watch_overflow.clone();
        let (thread_box, add_to_thread, followups, update, author) = (
            thread_box.clone(),
            add_to_thread.clone(),
            followups.clone(),
            update.clone(),
            author.clone(),
        );
        let session = session.clone();
        let last_text = last_text.clone();
        let error = error.clone();
        Rc::new(move |initial: &str| {
            if followups.borrow().len() >= MAX_FOLLOWUPS {
                return;
            }
            let view = gtk::TextView::builder()
                .wrap_mode(gtk::WrapMode::WordChar)
                .accepts_tab(false)
                .hexpand(true)
                .height_request(60)
                .top_margin(6)
                .css_classes(["compose-text"])
                .build();
            view.buffer().set_text(initial);
            crate::mentions::attach(&view, session.clone());
            track_focus(&view, &last_text);
            let number = followups.borrow().len() + 2;
            view.update_property(&[gtk::accessible::Property::Label(
                &gettext("Post {} du fil").replace("{}", &number.to_string()),
            )]);
            let counter = gtk::Label::builder()
                .halign(gtk::Align::End)
                .css_classes(["dim-label", "numeric", "caption"])
                .build();
            let remove = gtk::Button::builder()
                .icon_name("window-close-symbolic")
                .tooltip_text(gettext("Retirer ce post du fil"))
                .valign(gtk::Align::Start)
                .css_classes(["flat", "circular"])
                .build();
            remove.update_property(&[gtk::accessible::Property::Label(&gettext(
                "Retirer ce post du fil",
            ))]);
            // Images du post : vignettes, et un bouton pour en ajouter.
            let attachments: Rc<RefCell<Vec<Rc<Attachment>>>> = Rc::default();
            let tiles = gtk::Box::builder()
                .orientation(gtk::Orientation::Horizontal)
                .spacing(8)
                .visible(false)
                .build();
            let add_image = gtk::Button::builder()
                .icon_name("image-x-generic-symbolic")
                .tooltip_text(gettext("Ajouter une image à ce post"))
                .css_classes(["flat"])
                .build();
            add_image.update_property(&[gtk::accessible::Property::Label(&gettext(
                "Ajouter une image à ce post",
            ))]);
            {
                let (attachments, tiles, update, error) = (
                    attachments.clone(),
                    tiles.clone(),
                    update.clone(),
                    error.clone(),
                );
                add_image.connect_clicked(move |button| {
                    choose_images(button, &attachments, &tiles, &update, &error);
                });
            }
            paste_images(&view, &attachments, &tiles, &update);
            let footer = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            footer.append(&add_image);
            counter.set_hexpand(true);
            footer.append(&counter);
            let column = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .hexpand(true)
                .build();
            column.append(&view);
            column.append(&tiles);
            column.append(&footer);
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.append(
                &adw::Avatar::builder()
                    .size(32)
                    .text(&author)
                    .show_initials(true)
                    .valign(gtk::Align::Start)
                    .margin_start(4)
                    .margin_end(4)
                    .build(),
            );
            row.append(&column);
            row.append(&remove);
            thread_box.insert_child_after(
                &row,
                followups
                    .borrow()
                    .last()
                    .map(|f| f.row.upcast_ref::<gtk::Widget>()),
            );
            if followups.borrow().is_empty() {
                thread_box.reorder_child_after(&row, None::<&gtk::Widget>);
            }
            thread_box.reorder_child_after(&add_to_thread, Some(&row));
            // Déposées sur ce post, les images lui reviennent.
            drop_images(&row, &attachments, &tiles, &update, &error);
            {
                let update = update.clone();
                view.buffer().connect_changed(move |_| update());
            }
            watch_overflow(&view);
            {
                let (followups, thread_box, update) =
                    (followups.clone(), thread_box.clone(), update.clone());
                let weak_row = row.downgrade();
                remove.connect_clicked(move |_| {
                    let Some(row) = weak_row.upgrade() else {
                        return;
                    };
                    followups.borrow_mut().retain(|f| f.row != row);
                    thread_box.remove(&row);
                    update();
                });
            }
            followups.borrow_mut().push(Followup {
                row,
                view: view.clone(),
                counter,
                attachments,
                tiles,
                add_image,
            });
            update();
            if initial.is_empty() {
                view.grab_focus();
            }
        })
    };
    {
        let add_followup = add_followup.clone();
        add_to_thread.connect_clicked(move |_| add_followup(""));
    }

    // Au-delà de 300 caractères, la suite passe au début du post suivant du fil (créé au
    // besoin, dans la limite du fil), et l'écriture continue là. Coupé entre deux mots.
    let spill: Rc<dyn Fn(&gtk::TextView)> = {
        let (text, followups, add_followup, spill_cell) = (
            text.clone(),
            followups.clone(),
            add_followup.clone(),
            spill_cell.clone(),
        );
        Rc::new(move |view: &gtk::TextView| {
            let buffer = view.buffer();
            let value = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .to_string();
            let Some((head, tail)) = crate::richtext::split_overflow(&value, MAX_GRAPHEMES) else {
                return;
            };
            // Rang, parmi les posts suivants, de celui qui reçoit la suite.
            let next = if view == &text {
                0
            } else {
                match followups.borrow().iter().position(|f| &f.view == view) {
                    Some(index) => index + 1,
                    None => return,
                }
            };
            let following = followups.borrow().get(next).map(|f| f.view.clone());
            if following.is_none() && followups.borrow().len() >= MAX_FOLLOWUPS {
                // Fil complet : le compteur reste en rouge.
                return;
            }
            let focused = view.has_focus();
            buffer.set_text(&head);
            let target = match following {
                Some(target) => {
                    let next_buffer = target.buffer();
                    let existing = next_buffer
                        .text(&next_buffer.start_iter(), &next_buffer.end_iter(), false)
                        .to_string();
                    next_buffer.set_text(&if existing.trim().is_empty() {
                        tail.clone()
                    } else {
                        format!("{tail} {existing}")
                    });
                    target
                }
                None => {
                    add_followup(&tail);
                    let Some(target) = followups.borrow().last().map(|f| f.view.clone()) else {
                        return;
                    };
                    // Créé avec son texte : il peut déborder à son tour.
                    let spill = spill_cell.borrow().clone();
                    let weak = target.downgrade();
                    glib::idle_add_local_once(move || {
                        if let (Some(target), Some(spill)) = (weak.upgrade(), spill) {
                            spill(&target);
                        }
                    });
                    target
                }
            };
            // L'écriture continue juste après le texte déplacé.
            if focused {
                target.grab_focus();
                let target_buffer = target.buffer();
                let at = target_buffer.iter_at_offset(tail.chars().count() as i32);
                target_buffer.place_cursor(&at);
            }
        })
    };
    spill_cell.replace(Some(spill));
    watch_overflow(&text);

    // Brouillons : la liste, et le choix d'un brouillon qui remplit la boîte.
    {
        let (drafts_list, saved_drafts, text, draft_id, language_action, drafts_button) = (
            drafts_list.clone(),
            saved_drafts.clone(),
            text.clone(),
            draft_id.clone(),
            language_action.clone(),
            drafts_button.clone(),
        );
        let (followups, add_followup) = (followups.clone(), add_followup.clone());
        drafts_list.connect_row_activated(move |_, row| {
            let draft = saved_drafts.borrow().get(row.index() as usize).cloned();
            let Some(draft) = draft else { return };
            drafts_button.popdown();
            draft_id.replace(Some(draft.id.clone()));
            language_action.change_state(&draft.lang.to_variant());
            text.buffer().set_text(&draft.text);
            for followup in followups.borrow_mut().drain(..) {
                if let Some(parent) = followup.row.parent().and_downcast::<gtk::Box>() {
                    parent.remove(&followup.row);
                }
            }
            for more in &draft.more {
                add_followup(more);
            }
            text.grab_focus();
        });
    }
    for draft in saved_drafts.borrow().iter() {
        let first_line = draft.text.lines().next().unwrap_or_default();
        let saved = api::parse_datetime(&draft.saved)
            .map(|t| api::relative_time(t, chrono::Utc::now()))
            .unwrap_or_default();
        let row = adw::ActionRow::builder()
            .title(first_line)
            .title_lines(2)
            .subtitle(&saved)
            .use_markup(false)
            .activatable(true)
            .build();
        let delete = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Supprimer le brouillon"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        delete.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Supprimer le brouillon",
        ))]);
        let (id, saved_drafts, update, list, weak_row) = (
            draft.id.clone(),
            saved_drafts.clone(),
            update.clone(),
            drafts_list.downgrade(),
            row.downgrade(),
        );
        delete.connect_clicked(move |_| {
            if let Err(error) = drafts::remove(&id) {
                glib::g_debug!("tsubame", "brouillon : {error}");
            }
            saved_drafts.borrow_mut().retain(|d| d.id != id);
            if let (Some(list), Some(row)) = (list.upgrade(), weak_row.upgrade()) {
                list.remove(&row);
            }
            update();
        });
        row.add_suffix(&delete);
        drafts_list.append(&row);
    }

    // Aperçu du lien : après une pause dans la frappe, le premier lien du
    // texte (pas déjà retiré) est lu et proposé en carte.
    {
        let (link_box, link_state, update) = (link_box.clone(), link_state.clone(), update.clone());
        text.buffer().connect_changed(move |buffer| {
            let value = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let uri = crate::richtext::detect(&value)
                .into_iter()
                .find_map(|facet| match facet.feature {
                    crate::richtext::Feature::Link(uri) => Some(uri),
                    _ => None,
                })
                .filter(|uri| !link_state.dismissed.borrow().contains(uri));
            if *link_state.current.borrow() == uri {
                return;
            }
            link_state.current.replace(uri.clone());
            link_state.preview.replace(None);
            let generation = link_state.generation.get() + 1;
            link_state.generation.set(generation);
            show_link(&link_box, &link_state, &update, None, uri.is_some());
            let Some(uri) = uri else { return };
            let (link_box, link_state, update) =
                (link_box.clone(), link_state.clone(), update.clone());
            glib::spawn_future_local(async move {
                glib::timeout_future(std::time::Duration::from_millis(700)).await;
                if link_state.generation.get() != generation {
                    return;
                }
                let task = runtime().spawn(crate::link_preview::fetch(uri));
                let result = task.await.unwrap_or_else(|e| Err(e.to_string()));
                if link_state.generation.get() != generation {
                    return;
                }
                match result {
                    Ok((preview, thumb)) => {
                        let link = api::NewLink {
                            uri: preview.uri,
                            title: preview.title,
                            description: preview.description,
                            thumb,
                            thumb_blob: None,
                        };
                        link_state.preview.replace(Some(link.clone()));
                        show_link(&link_box, &link_state, &update, Some(&link), false);
                    }
                    Err(error) => {
                        glib::g_debug!("tsubame", "aperçu du lien : {error}");
                        show_link(&link_box, &link_state, &update, None, false);
                    }
                }
            });
        });
    }

    // État de départ : une citation peut se publier sans texte.
    update();

    // Ajouter des images : sélecteur de fichiers du système (portail en
    // Flatpak), coller (Ctrl+V) ou déposer des fichiers sur la boîte.
    {
        let (attachments, tiles, update, error) = (
            attachments.clone(),
            tiles.clone(),
            update.clone(),
            error.clone(),
        );
        add_image.connect_clicked(move |button| {
            choose_images(button, &attachments, &tiles, &update, &error);
        });
    }
    paste_images(&text, &attachments, &tiles, &update);
    drop_images(&content, &attachments, &tiles, &update, &error);
    {
        let last_text = last_text.clone();
        emoji.connect_clicked(move |_| {
            // Emprunt relâché avant grab_focus, qui met à jour last_text.
            let view = last_text.borrow().upgrade();
            if let Some(view) = view {
                view.grab_focus();
                view.emit_insert_emoji();
            }
        });
    }

    // Fermer avec un texte en cours : demander confirmation.
    // Fermer avec un texte en cours : demander confirmation, et proposer
    // de garder un brouillon pour un nouveau post.
    {
        let (text, language, draft_id, attachments, error) = (
            text.clone(),
            language.clone(),
            draft_id.clone(),
            attachments.clone(),
            error.clone(),
        );
        let followups = followups.clone();
        dialog.connect_close_attempt(move |dialog| {
            let has_images = !attachments.borrow().is_empty()
                || followups
                    .borrow()
                    .iter()
                    .any(|f| !f.attachments.borrow().is_empty());
            let body = if can_draft && has_images {
                gettext("Le brouillon garde le texte, mais pas les images.")
            } else if can_draft {
                gettext("Vous pouvez garder le texte en brouillon.")
            } else {
                gettext("Le texte saisi sera perdu.")
            };
            let confirm = adw::AlertDialog::new(
                Some(&if can_draft {
                    gettext("Garder ce post en brouillon ?")
                } else {
                    gettext("Abandonner ce post ?")
                }),
                Some(&body),
            );
            confirm.add_responses(&[
                ("continue", &gettext("Continuer la rédaction")),
                ("discard", &gettext("Abandonner")),
            ]);
            if can_draft {
                confirm.add_response("save", &gettext("Garder en brouillon"));
                confirm.set_response_appearance("save", adw::ResponseAppearance::Suggested);
                confirm.set_default_response(Some("save"));
            } else {
                confirm.set_default_response(Some("continue"));
            }
            confirm.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
            confirm.set_close_response("continue");
            let weak = dialog.downgrade();
            confirm.connect_response(Some("discard"), move |_, _| {
                if let Some(dialog) = weak.upgrade() {
                    dialog.force_close();
                }
            });
            let weak = dialog.downgrade();
            let (text, language, draft_id, error) = (
                text.clone(),
                language.clone(),
                draft_id.clone(),
                error.clone(),
            );
            let more: Vec<String> = followups
                .borrow()
                .iter()
                .map(Followup::text)
                .filter(|t| !t.trim().is_empty())
                .collect();
            confirm.connect_response(Some("save"), move |_, _| {
                let Some(dialog) = weak.upgrade() else { return };
                let buffer = text.buffer();
                let now = chrono::Utc::now().to_rfc3339();
                let draft = Draft {
                    id: draft_id.borrow().clone().unwrap_or_else(|| now.clone()),
                    text: buffer
                        .text(&buffer.start_iter(), &buffer.end_iter(), false)
                        .to_string(),
                    more: more.clone(),
                    lang: language.get().to_owned(),
                    saved: now,
                };
                match drafts::put(draft) {
                    Ok(()) => dialog.force_close(),
                    Err(failure) => {
                        glib::g_debug!("tsubame", "brouillon : {failure}");
                        error.set_label(&gettext("Le brouillon n'a pas pu être enregistré."));
                        error.set_visible(true);
                    }
                }
            });
            confirm.present(Some(dialog));
        });
    }
    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
    }

    // Publier.
    let on_published = Rc::new(on_published);
    let parent_ref = reply_to.as_ref().and_then(|post| {
        Some(StrongRef {
            uri: post.uri.clone()?,
            cid: post.cid.clone()?,
        })
    });
    let quote_ref = quote.as_ref().and_then(|post| {
        Some(StrongRef {
            uri: post.uri.clone()?,
            cid: post.cid.clone()?,
        })
    });
    let reply = parent_ref.clone().map(|parent| {
        let root = reply_to
            .as_ref()
            .and_then(|post| post.reply_root.clone())
            .unwrap_or_else(|| parent.clone());
        (root, parent)
    });
    let do_publish = {
        let (dialog, text, publish, error, toasts, busy, language, attachments, draft_id) = (
            dialog.clone(),
            text.clone(),
            publish.clone(),
            error.clone(),
            toasts.clone(),
            busy.clone(),
            language.clone(),
            attachments.clone(),
            draft_id.clone(),
        );
        let followups = followups.clone();
        let link_state = link_state.clone();
        move || {
            let more: Vec<ThreadPost> = followups
                .borrow()
                .iter()
                .map(|f| ThreadPost {
                    text: f.text().trim().to_owned(),
                    images: images_of(&f.attachments),
                    video: video_of(&f.attachments),
                })
                .collect();
            if more.iter().any(|post| {
                validate(
                    &post.text,
                    post.images.len() + usize::from(post.video.is_some()),
                )
                .is_err()
            }) {
                return;
            }
            let buffer = text.buffer();
            let value = buffer
                .text(&buffer.start_iter(), &buffer.end_iter(), false)
                .trim()
                .to_owned();
            let images = images_of(&attachments);
            let video = video_of(&attachments);
            let media = images.len() + usize::from(video.is_some());
            if validate(&value, media + quoting).is_err() || busy.get() {
                return;
            }
            let Some(session) = session.clone() else {
                // Mode démonstration : rien n'est envoyé.
                toasts.add_toast(adw::Toast::new(&gettext(
                    "Mode démonstration : rien n'est publié.",
                )));
                dialog.force_close();
                return;
            };
            busy.set(true);
            publish.set_sensitive(false);
            publish.set_label(&gettext("Publication…"));
            // Vidéo : l'avancement de l'envoi puis de la conversion
            // s'affiche dans le bouton, tant que la publication dure.
            if let Some(progress) = video.as_ref().and_then(|v| v.progress.clone()) {
                let (publish, busy) = (publish.downgrade(), busy.clone());
                glib::timeout_add_local(std::time::Duration::from_millis(500), move || {
                    let Some(publish) = publish.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if !busy.get() {
                        return glib::ControlFlow::Break;
                    }
                    let value = progress.load(std::sync::atomic::Ordering::Relaxed);
                    publish.set_label(&video_progress_label(value));
                    glib::ControlFlow::Continue
                });
            }
            text.set_editable(false);
            error.set_visible(false);
            let post = NewPost {
                text: value,
                langs: vec![language.get().to_owned()],
                reply: reply.clone(),
                images: Vec::new(),
                quote: quote_ref.clone(),
                link: link_state.preview.borrow().clone(),
                reply_rule: reply_rule.borrow().clone(),
                no_quotes: no_quotes.get(),
                self_label: *self_label.borrow(),
                video,
            };
            let task = runtime().spawn(async move {
                // Images réduites et réencodées hors de la boucle GTK.
                let mut post = post;
                post.images = prepare_images(images).await?;
                // En boîte : le futur de publication est profond.
                let langs = post.langs.clone();
                let label = post.self_label;
                let root = post.reply.as_ref().map(|(root, _)| root.clone());
                let published = Box::pin(api::publish(session.clone(), post)).await?;
                // Posts suivants : chacun répond au précédent. Un échec
                // arrête le fil, sans rien republier.
                let root = root.unwrap_or_else(|| published.post.clone());
                let mut parent = published.post.clone();
                let mut failure = None;
                let mut done = 0;
                for ThreadPost {
                    text,
                    images,
                    video,
                } in more
                {
                    let images = match prepare_images(images).await {
                        Ok(images) => images,
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    };
                    let has_images = !images.is_empty() || video.is_some();
                    let next = NewPost {
                        text,
                        langs: langs.clone(),
                        reply: Some((root.clone(), parent.clone())),
                        images,
                        quote: None,
                        reply_rule: api::ReplyRule::default(),
                        no_quotes: false,
                        self_label: label.filter(|_| has_images),
                        video,
                        link: None,
                    };
                    match Box::pin(api::publish(session.clone(), next)).await {
                        Ok(next) => {
                            parent = next.post;
                            done += 1;
                        }
                        Err(error) => {
                            failure = Some(error);
                            break;
                        }
                    }
                }
                Ok((published, done, failure))
            });
            let total = followups.borrow().len();
            let (dialog, text, publish, error, toasts, busy, on_published, parent_uri) = (
                dialog.clone(),
                text.clone(),
                publish.clone(),
                error.clone(),
                toasts.clone(),
                busy.clone(),
                on_published.clone(),
                parent_ref.as_ref().map(|p| p.uri.clone()),
            );
            let draft_id = draft_id.clone();
            glib::spawn_future_local(async move {
                let result = task.await.unwrap_or_else(|_| {
                    Err(api::ApiError::new(gettext(
                        "La publication a été interrompue.",
                    )))
                });
                busy.set(false);
                match result {
                    Ok((published, done, failure)) => {
                        toasts.add_toast(adw::Toast::new(&if let Some(failure) = failure {
                            glib::g_debug!("tsubame", "fil : {}", failure.message);
                            gettext("Fil publié en partie : {} posts sur {}.")
                                .replacen("{}", &(done + 1).to_string(), 1)
                                .replacen("{}", &(total + 1).to_string(), 1)
                        } else if published.gates_failed {
                            gettext(
                                "Post publié, mais ses réglages de réponse et de citation n'ont pas été enregistrés.",
                            )
                        } else if total > 0 {
                            gettext("Fil publié.")
                        } else if parent_uri.is_some() {
                            gettext("Réponse publiée.")
                        } else {
                            gettext("Post publié.")
                        }));
                        if let Some(id) = draft_id.borrow().as_deref()
                            && let Err(error) = drafts::remove(id)
                        {
                            glib::g_debug!("tsubame", "brouillon : {error}");
                        }
                        dialog.force_close();
                        on_published(parent_uri);
                    }
                    Err(failure) => {
                        error.set_label(&failure.message);
                        error.set_visible(true);
                        publish.set_label(&gettext("Publier"));
                        publish.set_sensitive(true);
                        text.set_editable(true);
                    }
                }
            });
        }
    };
    let do_publish = Rc::new(do_publish);
    {
        let do_publish = do_publish.clone();
        publish.connect_clicked(move |_| do_publish());
    }
    // Ctrl+Entrée publie.
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("<Control>Return"),
        Some(gtk::CallbackAction::new(move |_, _| {
            do_publish();
            glib::Propagation::Stop
        })),
    ));
    dialog.add_controller(shortcuts);

    dialog.present(Some(parent));
    text.grab_focus();
}

/// Côté des vignettes, en pixels.
const THUMBNAIL: i32 = 96;
/// Images jointes à un post, au plus.
const MAX_IMAGES: usize = 4;
/// Longueur maximale d'un texte alternatif sur Bluesky.
const MAX_ALT: usize = 2000;
/// Longueur maximale du texte alternatif d'une vidéo.
const MAX_VIDEO_ALT: usize = 1000;
/// Taille maximale d'une vidéo, en octets.
const MAX_VIDEO_BYTES: usize = 100 * 1024 * 1024;

/// Image ou vidéo jointe : le fichier tel quel (préparé à la publication),
/// son aperçu et son texte alternatif.
struct Attachment {
    bytes: glib::Bytes,
    paintable: gdk::Paintable,
    /// Pour une vidéo ou un GIF animé : son type MIME.
    video: Option<String>,
    alt: RefCell<String>,
    /// Sous-titres d'une vidéo.
    captions: RefCell<Vec<api::Caption>>,
    tile: gtk::Overlay,
    alt_button: gtk::Button,
}

impl Attachment {
    /// « + ALT » ou « ALT ✓ », comme dans la maquette, et les noms
    /// accessibles qui vont avec.
    fn update_alt(&self) {
        let has_alt = !self.alt.borrow().trim().is_empty();
        self.alt_button.set_label(&if has_alt {
            gettext("ALT ✓")
        } else {
            gettext("+ ALT")
        });
        let (button, image) = if has_alt {
            (
                gettext("Modifier le texte alternatif"),
                self.alt.borrow().clone(),
            )
        } else {
            (
                gettext("Ajouter un texte alternatif"),
                if self.video.as_deref() == Some("image/gif") {
                    gettext("GIF sans texte alternatif")
                } else if self.video.is_some() {
                    gettext("Vidéo sans texte alternatif")
                } else {
                    gettext("Image sans texte alternatif")
                },
            )
        };
        self.alt_button
            .update_property(&[gtk::accessible::Property::Label(&button)]);
        self.tile
            .update_property(&[gtk::accessible::Property::Label(&image)]);
    }
}

/// Vignette carrée de `THUMBNAIL` pixels. `GtkPicture` demande la taille
/// réelle de l'image ; deux `AdwClamp` la bornent en largeur et en hauteur.
fn thumbnail_frame(picture: &gtk::Picture) -> adw::Clamp {
    let vertical = adw::Clamp::builder()
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(THUMBNAIL)
        .tightening_threshold(THUMBNAIL)
        .child(picture)
        .build();
    adw::Clamp::builder()
        .maximum_size(THUMBNAIL)
        .tightening_threshold(THUMBNAIL)
        .halign(gtk::Align::Start)
        .child(&vertical)
        .build()
}

/// Débordement d'un post vers le suivant, connu une fois la boîte construite.
type SpillCell = Rc<RefCell<Option<Rc<dyn Fn(&gtk::TextView)>>>>;

/// Post suivant d'un fil, prêt à partir.
struct ThreadPost {
    text: String,
    images: Vec<RawImage>,
    video: Option<api::NewVideo>,
}

/// Image jointe telle quelle, avec son texte alternatif.
type RawImage = (Vec<u8>, String);

/// Les images jointes et leur texte alternatif, pour la publication.
fn images_of(attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>) -> Vec<RawImage> {
    attachments
        .borrow()
        .iter()
        .filter(|a| a.video.is_none())
        .map(|a| (a.bytes.to_vec(), a.alt.borrow().trim().to_owned()))
        .collect()
}

/// La vidéo jointe, avec sa taille si le lecteur l'a lue.
fn video_of(attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>) -> Option<api::NewVideo> {
    attachments.borrow().iter().find_map(|a| {
        let mime = a.video.as_ref()?;
        let (width, height) = (
            a.paintable.intrinsic_width(),
            a.paintable.intrinsic_height(),
        );
        Some(api::NewVideo {
            bytes: a.bytes.to_vec(),
            captions: a.captions.borrow().clone(),
            mime: mime.clone(),
            alt: a.alt.borrow().trim().to_owned(),
            size: (width > 0 && height > 0).then_some((width as u32, height as u32)),
            // Un GIF se montre en boucle, sans commandes.
            presentation: (mime == "image/gif").then_some("gif"),
            blob: None,
            progress: Some(Default::default()),
        })
    })
}

/// Texte du bouton pendant la publication d'une vidéo.
fn video_progress_label(value: u8) -> String {
    match value {
        api::VIDEO_SENDING => gettext("Envoi de la vidéo…"),
        0 => gettext("Publication…"),
        percent => gettext("Conversion de la vidéo : {} %").replace("{}", &percent.to_string()),
    }
}

fn has_video(attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>) -> bool {
    attachments.borrow().iter().any(|a| a.video.is_some())
}

/// Réduit et réencode les images hors de la boucle GTK.
async fn prepare_images(images: Vec<RawImage>) -> Result<Vec<NewImage>, api::ApiError> {
    let mut prepared_images = Vec::new();
    for (bytes, alt) in images {
        let prepared = tokio::task::spawn_blocking(move || photo::prepare(&bytes))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r)
            .map_err(|e| {
                api::ApiError::new(
                    gettext("Une image n'a pas pu être préparée : {}").replace("{}", &e),
                )
            })?;
        prepared_images.push(NewImage { prepared, alt });
    }
    Ok(prepared_images)
}

/// Joint les fichiers donnés, dans la limite de `MAX_IMAGES`.
fn load_images(
    files: Vec<gio::File>,
    attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: &gtk::Box,
    update: &Rc<dyn Fn()>,
    error: &gtk::Label,
) {
    let (attachments, tiles, update, error) = (
        attachments.clone(),
        tiles.clone(),
        update.clone(),
        error.clone(),
    );
    glib::spawn_future_local(async move {
        for file in files {
            if attachments.borrow().len() >= MAX_IMAGES {
                break;
            }
            let Ok((bytes, _)) = file.load_bytes_future().await else {
                error.set_label(&gettext("Ce fichier n'a pas pu être lu."));
                error.set_visible(true);
                continue;
            };
            let name = file.basename();
            let (content_type, _) = gio::content_type_guess(name.as_deref(), &bytes[..]);
            let mime = gio::content_type_get_mime_type(&content_type)
                .map(|m| m.to_string())
                .unwrap_or_default();
            // Une vidéo (ou un GIF animé, converti en vidéo par Bluesky) se
            // publie seule ; des images, jusqu'à quatre.
            let as_video = mime.starts_with("video/") || mime == "image/gif";
            let refusal = if as_video && !attachments.borrow().is_empty() {
                Some(gettext("Une vidéo se publie seule, sans images."))
            } else if as_video && bytes.len() > MAX_VIDEO_BYTES {
                Some(gettext("Cette vidéo dépasse 100 Mo."))
            } else if !as_video && has_video(&attachments) {
                Some(gettext("Une vidéo se publie seule, sans images."))
            } else {
                None
            };
            if let Some(refusal) = refusal {
                error.set_label(&refusal);
                error.set_visible(true);
                continue;
            }
            if mime.starts_with("video/") {
                let paintable = gtk::MediaFile::for_file(&file).upcast();
                attach(&attachments, &tiles, &update, bytes, paintable, Some(mime));
                continue;
            }
            // Un GIF se montre par sa première image.
            let video = as_video.then_some(mime);
            match gdk::Texture::from_bytes(&bytes) {
                Ok(texture) => attach(
                    &attachments,
                    &tiles,
                    &update,
                    bytes,
                    texture.upcast(),
                    video,
                ),
                Err(_) => {
                    error.set_label(&gettext("Ce fichier n'est pas une image lisible."));
                    error.set_visible(true);
                }
            }
        }
        update();
    });
}

/// Ouvre le sélecteur de fichiers du système (portail en Flatpak).
fn choose_images(
    from: &impl IsA<gtk::Widget>,
    attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: &gtk::Box,
    update: &Rc<dyn Fn()>,
    error: &gtk::Label,
) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("Images et vidéos")));
    for mime in [
        "image/png",
        "image/jpeg",
        "image/webp",
        "image/gif",
        "video/mp4",
        "video/quicktime",
        "video/webm",
        "video/mpeg",
    ] {
        filter.add_mime_type(mime);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let chooser = gtk::FileDialog::builder()
        .title(gettext("Ajouter des images ou une vidéo"))
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    let window = from.root().and_downcast::<gtk::Window>();
    let (attachments, tiles, update, error) = (
        attachments.clone(),
        tiles.clone(),
        update.clone(),
        error.clone(),
    );
    chooser.open_multiple(window.as_ref(), gio::Cancellable::NONE, move |result| {
        let Ok(files) = result else { return };
        let files = files.iter::<gio::File>().filter_map(Result::ok).collect();
        load_images(files, &attachments, &tiles, &update, &error);
    });
}

/// Ctrl+V d'une image dans la zone de texte : elle est jointe au post.
fn paste_images(
    view: &gtk::TextView,
    attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: &gtk::Box,
    update: &Rc<dyn Fn()>,
) {
    let (attachments, tiles, update) = (attachments.clone(), tiles.clone(), update.clone());
    view.connect_paste_clipboard(move |view| {
        let clipboard = view.clipboard();
        if !clipboard
            .formats()
            .contains_type(gdk::Texture::static_type())
        {
            return; // Du texte : collage habituel.
        }
        view.stop_signal_emission_by_name("paste-clipboard");
        let (attachments, tiles, update) = (attachments.clone(), tiles.clone(), update.clone());
        glib::spawn_future_local(async move {
            let Ok(Some(texture)) = clipboard.read_texture_future().await else {
                return;
            };
            if attachments.borrow().len() >= MAX_IMAGES {
                return;
            }
            if has_video(&attachments) {
                return;
            }
            let bytes = texture.save_to_png_bytes();
            attach(&attachments, &tiles, &update, bytes, texture.upcast(), None);
            update();
        });
    });
}

/// Fichiers déposés sur `widget` : joints au post.
fn drop_images(
    widget: &impl IsA<gtk::Widget>,
    attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: &gtk::Box,
    update: &Rc<dyn Fn()>,
    error: &gtk::Label,
) {
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    let (attachments, tiles, update, error) = (
        attachments.clone(),
        tiles.clone(),
        update.clone(),
        error.clone(),
    );
    drop.connect_drop(move |_, value, _, _| {
        let Ok(list) = value.get::<gdk::FileList>() else {
            return false;
        };
        load_images(list.files(), &attachments, &tiles, &update, &error);
        true
    });
    widget.add_controller(drop);
}

/// Ajoute une vignette : l'image, « Retirer l'image » et le bouton du
/// texte alternatif.
fn attach(
    attachments: &Rc<RefCell<Vec<Rc<Attachment>>>>,
    tiles: &gtk::Box,
    update: &Rc<dyn Fn()>,
    bytes: glib::Bytes,
    paintable: gdk::Paintable,
    video: Option<String>,
) {
    let picture = gtk::Picture::builder()
        .paintable(&paintable)
        .content_fit(gtk::ContentFit::Cover)
        .width_request(THUMBNAIL)
        .height_request(THUMBNAIL)
        .css_classes(["compose-thumb"])
        .build();
    let remove = gtk::Button::builder()
        .icon_name("window-close-symbolic")
        .halign(gtk::Align::End)
        .valign(gtk::Align::Start)
        .tooltip_text(gettext("Retirer l'image"))
        .css_classes(["circular", "osd", "compose-thumb-button"])
        .build();
    remove.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Retirer l'image",
    ))]);
    let alt_button = gtk::Button::builder()
        .halign(gtk::Align::Start)
        .valign(gtk::Align::End)
        .css_classes(["osd", "compose-thumb-button", "compose-alt"])
        .build();
    let tile = gtk::Overlay::builder()
        .child(&thumbnail_frame(&picture))
        .overflow(gtk::Overflow::Hidden)
        .accessible_role(gtk::AccessibleRole::Group)
        .css_classes(["compose-tile"])
        .build();
    if let Some(mime) = &video {
        // Marque « vidéo » ou « GIF » au centre de la vignette.
        let badge = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .css_classes(["osd", "compose-play"])
            .build();
        if mime == "image/gif" {
            badge.append(
                &gtk::Label::builder()
                    .label(gettext("GIF"))
                    .accessible_role(gtk::AccessibleRole::Presentation)
                    .css_classes(["compose-alt"])
                    .build(),
            );
        } else {
            badge.append(&crate::card::decorative_icon(
                "media-playback-start-symbolic",
            ));
        }
        tile.add_overlay(&badge);
    }
    if let Some(media) = paintable.downcast_ref::<gtk::MediaFile>() {
        // GtkMediaFile ne dessine rien avant la lecture : on lit sans son
        // jusqu'à la première image, puis on s'arrête.
        media.set_muted(true);
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let id = {
            let handler = handler.clone();
            media.connect_invalidate_contents(move |media| {
                media.pause();
                if let Some(id) = handler.take() {
                    media.disconnect(id);
                }
            })
        };
        handler.replace(Some(id));
        media.play();
    }
    tile.add_overlay(&remove);
    tile.add_overlay(&alt_button);
    tiles.append(&tile);

    let attachment = Rc::new(Attachment {
        bytes,
        paintable,
        video,
        alt: RefCell::default(),
        captions: RefCell::default(),
        tile: tile.clone(),
        alt_button: alt_button.clone(),
    });
    attachment.update_alt();
    attachments.borrow_mut().push(attachment.clone());

    {
        let (attachments, tiles, update, attachment) = (
            attachments.clone(),
            tiles.clone(),
            update.clone(),
            Rc::downgrade(&attachment),
        );
        remove.connect_clicked(move |_| {
            let Some(attachment) = attachment.upgrade() else {
                return;
            };
            tiles.remove(&attachment.tile);
            attachments
                .borrow_mut()
                .retain(|a| !Rc::ptr_eq(a, &attachment));
            update();
        });
    }
    let weak = Rc::downgrade(&attachment);
    alt_button.connect_clicked(move |button| {
        if let Some(attachment) = weak.upgrade() {
            edit_alt(button, &attachment);
        }
    });
}

/// Rappel connu une fois construit (une rangée qui reconstruit sa propre liste).
type LateCallback = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Groupe « Sous-titres » de la boîte du texte alternatif d'une vidéo : la langue, « Ajouter un
/// fichier… » (WebVTT) et les fichiers choisis, chacun avec « Retirer ». Un nouveau fichier
/// remplace celui de la même langue.
fn captions_group(
    dialog: &adw::Dialog,
    captions: Rc<RefCell<Vec<api::Caption>>>,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Sous-titres"))
        .description(gettext("Fichiers WebVTT (.vtt), un par langue."))
        .build();
    let names: Vec<&str> = LANGUAGES.iter().map(|(_, name)| *name).collect();
    let language = adw::ComboRow::builder()
        .title(gettext("Langue des sous-titres"))
        .model(&gtk::StringList::new(&names))
        .selected(
            LANGUAGES
                .iter()
                .position(|(code, _)| *code == default_language())
                .unwrap_or(0) as u32,
        )
        .build();
    let add = gtk::Button::builder()
        .label(gettext("Ajouter un fichier…"))
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let error = gtk::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .visible(false)
        .accessible_role(gtk::AccessibleRole::Alert)
        .css_classes(["error", "caption"])
        .build();
    group.set_header_suffix(Some(&add));
    group.add(&language);
    group.add(&error);

    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    let refill: LateCallback = Rc::default();
    let fill: Rc<dyn Fn()> = {
        let (group, captions, rows, add, refill) = (
            group.downgrade(),
            captions.clone(),
            rows.clone(),
            add.clone(),
            refill.clone(),
        );
        Rc::new(move || {
            let Some(group) = group.upgrade() else { return };
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            for caption in captions.borrow().iter() {
                let name = language_name(&caption.lang);
                let row = adw::ActionRow::builder()
                    .title(name)
                    .subtitle(
                        ngettext("{} octet", "{} octets", caption.bytes.len() as u32)
                            .replace("{}", &caption.bytes.len().to_string()),
                    )
                    .build();
                let remove = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(gettext("Retirer"))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                remove.update_property(&[gtk::accessible::Property::Label(
                    &gettext("Retirer les sous-titres : {}").replace("{}", name),
                )]);
                let (lang, captions, refill) =
                    (caption.lang.clone(), captions.clone(), refill.clone());
                remove.connect_clicked(move |_| {
                    captions.borrow_mut().retain(|c| c.lang != lang);
                    let refill = refill.borrow().clone();
                    if let Some(refill) = refill {
                        glib::idle_add_local_once(move || refill());
                    }
                });
                row.add_suffix(&remove);
                group.add(&row);
                rows.borrow_mut().push(row);
            }
            add.set_sensitive(captions.borrow().len() < api::MAX_CAPTIONS);
        })
    };
    refill.replace(Some(fill.clone()));
    fill();

    let dialog = dialog.downgrade();
    add.connect_clicked(move |_| {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("Sous-titres WebVTT")));
        filter.add_mime_type(api::CAPTION_MIME);
        filter.add_suffix("vtt");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let chooser = gtk::FileDialog::builder()
            .title(gettext("Choisir des sous-titres"))
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        let window = dialog
            .upgrade()
            .and_then(|d| d.root())
            .and_downcast::<gtk::Window>();
        let lang = LANGUAGES
            .get(language.selected() as usize)
            .map(|(code, _)| (*code).to_owned())
            .unwrap_or_default();
        let (captions, error, fill) = (captions.clone(), error.clone(), fill.clone());
        chooser.open(window.as_ref(), gio::Cancellable::NONE, move |result| {
            let Ok(file) = result else { return };
            glib::spawn_future_local(async move {
                let bytes = match file.load_bytes_future().await {
                    Ok((bytes, _)) => bytes.to_vec(),
                    Err(_) => Vec::new(),
                };
                if let Some(refusal) = api::caption_refusal(&bytes) {
                    error.set_label(&refusal);
                    error.set_visible(true);
                    return;
                }
                error.set_visible(false);
                {
                    let mut captions = captions.borrow_mut();
                    captions.retain(|c| c.lang != lang);
                    captions.push(api::Caption {
                        lang,
                        bytes,
                        blob: None,
                    });
                }
                fill();
            });
        });
    });
    group
}

/// Boîte du texte alternatif : l'image en grand, le texte, un compteur.
fn edit_alt(parent: &gtk::Button, attachment: &Rc<Attachment>) {
    let dialog = adw::Dialog::builder()
        .title(gettext("Texte alternatif"))
        .content_width(480)
        .build();
    let cancel = gtk::Button::with_label(&gettext("Annuler"));
    let save = gtk::Button::builder()
        .label(gettext("Enregistrer"))
        .css_classes(["suggested-action"])
        .build();
    let header = adw::HeaderBar::builder()
        .show_start_title_buttons(false)
        .show_end_title_buttons(false)
        .build();
    header.pack_start(&cancel);
    header.pack_end(&save);

    let preview = gtk::Picture::builder()
        .paintable(&attachment.paintable)
        .content_fit(gtk::ContentFit::Contain)
        .height_request(200)
        .build();
    let is_video = attachment.video.is_some();
    let limit = if is_video { MAX_VIDEO_ALT } else { MAX_ALT };
    preview.update_property(&[gtk::accessible::Property::Label(&if is_video {
        gettext("Vidéo à décrire")
    } else {
        gettext("Image à décrire")
    })]);
    let text = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .height_request(96)
        .top_margin(8)
        .bottom_margin(8)
        .left_margin(8)
        .right_margin(8)
        .css_classes(["card", "compose-alt-text"])
        .build();
    text.buffer().set_text(&attachment.alt.borrow());
    text.update_property(&[gtk::accessible::Property::Label(&gettext(
        "Texte alternatif",
    ))]);
    let help = gtk::Label::builder()
        .label(if is_video {
            gettext("Décrivez ce que montre la vidéo pour les personnes qui ne la voient pas.")
        } else {
            gettext("Décrivez ce que montre l'image pour les personnes qui ne la voient pas.")
        })
        .wrap(true)
        .xalign(0.0)
        .css_classes(["dim-label", "caption"])
        .build();
    let counter = gtk::Label::builder()
        .xalign(1.0)
        .css_classes(["dim-label", "numeric", "caption"])
        .build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(&preview);
    content.append(&text);
    content.append(&help);
    content.append(&counter);
    // Sous-titres d'une vidéo (pas d'un GIF), enregistrés avec le texte.
    let captions = Rc::new(RefCell::new(attachment.captions.borrow().clone()));
    if is_video && attachment.video.as_deref() != Some("image/gif") {
        content.append(&captions_group(&dialog, captions.clone()));
    }
    let view = adw::ToolbarView::builder()
        .content(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .child(&content)
                .build(),
        )
        .build();
    view.add_top_bar(&header);
    dialog.set_child(Some(&view));

    let refresh = {
        let (counter, save) = (counter.clone(), save.clone());
        move |buffer: &gtk::TextBuffer| {
            let value = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            let count = grapheme_count(&value);
            counter.set_label(&format!("{count} / {limit}"));
            save.set_sensitive(count <= limit);
            if count > limit {
                counter.add_css_class("error");
            } else {
                counter.remove_css_class("error");
            }
        }
    };
    refresh(&text.buffer());
    text.buffer().connect_changed(refresh);
    {
        let dialog = dialog.clone();
        cancel.connect_clicked(move |_| {
            dialog.close();
        });
    }
    {
        let (dialog, text, attachment) = (dialog.clone(), text.clone(), attachment.clone());
        save.connect_clicked(move |_| {
            attachment.captions.replace(captions.borrow().clone());
            let buffer = text.buffer();
            attachment.alt.replace(
                buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .to_string(),
            );
            attachment.update_alt();
            dialog.close();
        });
    }
    dialog.present(Some(parent));
    text.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_or_too_long_posts_cannot_be_published() {
        assert_eq!(validate("Bonjour", 0), Ok(7));
        assert_eq!(validate("   \n ", 0), Err(5));
        // Un post fait seulement d'images peut être publié.
        assert_eq!(validate("", 1), Ok(0));
        assert_eq!(validate(&"é".repeat(300), 0), Ok(300));
        assert_eq!(validate(&"é".repeat(301), 2), Err(301));
    }

    #[test]
    fn languages_have_names() {
        assert_eq!(language_name("de"), "Deutsch");
        assert!(
            LANGUAGES
                .iter()
                .any(|(code, _)| *code == default_language())
        );
    }
}
