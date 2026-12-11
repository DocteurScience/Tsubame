# Journal des changements

Les évolutions de Tsubame visibles par les personnes qui l'utilisent ou le
distribuent, de la plus récente à la plus ancienne. Le détail est dans
l'historique git ; l'état de chaque fonction, dans `docs/design.md`.

Chaque changement ajoute une ligne sous « Non publié ». À la publication d'une
version, cette section prend le numéro et la date de la version, et son
résumé va dans les notes de version de
`data/io.github.DocteurScience.Tsubame.metainfo.xml.in` (affichées par GNOME
Logiciels et Flathub).

## Non publié

### Compte

- Plusieurs comptes : en ajouter un, passer de l'un à l'autre depuis le menu principal, qui indique les notifications non lues des autres comptes.
- Préférences « Compte » : identifiant, lien vers la gestion du compte, export des données, changer d'identifiant, mots de passe d'application.

### Modération

- Mots masqués pour une durée, ou dans les mots-clics seulement.
- Signaler un message ; envoyer un signalement à un service d'étiquetage suivi.
- Le texte d'un post étiqueté sans image se cache sous un avertissement ; un profil étiqueté aussi (bannière, avatar, bio).
- Préférences : listes de modération suivies.
- S'abonner à des services d'étiquetage tiers, ou s'en désabonner ; régler chacune de leurs étiquettes.

### Écrire

- Au-delà de 300 caractères, le texte continue tout seul dans un nouveau post du fil.
- 22 langues proposées pour les posts.
- Qui peut répondre : plusieurs groupes à la fois, et les membres de vos listes.
- Vidéo : avancement de l'envoi et de la conversion, limites du compte vérifiées avant l'envoi.
- Sous-titres d'une vidéo (fichiers WebVTT, un par langue).
- Émojis, coller une image (Ctrl+V) ou la déposer sur la boîte de rédaction.
- Étiquette de contenu sur les images (nudité, contenu sexuel, violence).
- Images dans les posts suivants d'un fil.
- Publier une vidéo ou un GIF animé (100 Mo au plus), avec son texte alternatif.

### Lire

- Palier mobile : la fenêtre n'est plus rognée à droite, ni dans les colonnes ni dans la discussion. Il commence sous 640 sp au lieu de 480, là où la barre latérale et une colonne ne tiennent plus côte à côte. L'écran de connexion, caché, n'impose plus sa largeur ; « n réponses › » passe sous les boutons ; les marges des cartes se resserrent (cibles de 44 px gardées) ; les compteurs à zéro ne sont plus affichés.
- Correction : dans la carte d'une conversation, J'aime, Reposter et les autres boutons du post d'origine et du post intermédiaire font leur action au lieu d'ouvrir le post ; un j'aime, un repost ou un signet ne s'efface plus quand le post est réaffiché ; un post ouvert depuis une carte s'affiche dans le volet Discussion quand il est visible.
- Colonnes : une discussion forme une seule carte, du post d'origine à la dernière réponse, dans l'ordre chronologique, et n'apparaît qu'une fois.
- Colonnes à plat, séparées par un trait, au lieu de cadres arrondis.
- Discussion : la conversation du post ouvert, du post d'origine à la suite de son auteur, forme une seule carte, comme dans les colonnes ; les réponses sont une liste à plat, et « n réponses › » ouvre un post avec les siennes.
- Répondre à une réponse : dans la discussion, les réponses ont leurs boutons, et un clic en ouvre une avec ses propres réponses.
- La colonne Notifications reste toujours ouverte, à droite.
- Vidéo illisible : la raison s'affiche. Le Snap contient les greffons GStreamer des vidéos de Bluesky (HLS, H.264).
- Une réponse affiche au-dessus le post auquel elle répond.
- Mode démonstration : heures et dates dans la langue de l'interface.
- Heure sur 12 heures en anglais.
- « À propos du flux » : description, créateur, et aimer un flux.
- Vidéos en plein écran.
- Visionneuse : zoom (boutons, +, -, 0) et enregistrement de l'image.
- Notifications regroupées : avatars et liste des personnes, groupes poursuivis d'une page à l'autre.
- GIF reçus lus en boucle, sans son, d'un clic.
- Langue proposée pour les posts, filtre des posts par langue, « Traduire » dans le menu d'un post.
- Profils : « Suivi par … » (comptes que vous suivez), notifications d'activité d'un compte, onglets Vidéos, Flux, Listes et Starter packs.
- Messages : actualisation automatique, messages plus anciens, nouvelle conversation, réactions, partage de posts (qui s'ouvrent d'un clic), couper les notifications d'une conversation ou la quitter, choisir qui peut vous écrire, bouton « Envoyer un message » sur les profils.
- Listes : créer, modifier (nom, description, image), supprimer, ajouter ou retirer des comptes ; masquer ou bloquer les comptes d'une liste de modération ; épingler une liste comme colonne.
- Explorer : onglets Pour vous, Tendances (catégorie, nombre de posts, sujets en hausse), Flux, Starter packs et Personnes.
- Starter packs dans Explorer : voir leurs comptes et leurs flux, tout suivre ; créer, modifier et supprimer les siens, y ajouter des comptes et jusqu'à trois flux.
- Recherche de flux dans Explorer.
- Liens, mentions et mots-dièse cliquables dans les posts, y compris les posts cités ; page d'un mot-dièse.
- Page « Flux » : épingler, réordonner (boutons ou glisser-déposer), retirer ses flux ; découvrir et
  rechercher des flux, les ouvrir, les ajouter.

### Intégration continue

- Durée maximale des jobs : un blocage échoue au bout d'une heure au lieu de
  tourner six heures.

## 0.1.0 (en préparation)

Première version.

### Lire

- Colonnes de cartes côte à côte (Following, Discover, notifications, flux
  épinglés), composées par l'utilisateur et gardées d'une session à l'autre ;
  une colonne en mobile, jusqu'à 360 px.
- Volet de discussion à droite, en dessous ou masqué, ou en page.
- Posts cités, cartes de liens, grille d'images et visionneuse avec texte
  alternatif, vidéos lues dans la carte.
- Étiquettes de contenu : avertissement flouté ou post masqué, selon les
  préférences.
- Explorer et recherche, signets, listes, profils (abonnés, abonnements,
  qui a aimé ou reposté).
- Notifications : filtre Toutes ou Mentions, regroupement (« Pierre et
  4 autres ont aimé votre post »), notifications du bureau.
- Messagerie privée.

### Écrire

- Posts avec images et texte alternatif, réponses, citations, fils de
  plusieurs posts, brouillons.
- Suggestions de mentions, aperçu des liens, choix de qui peut répondre et
  citer.
- Modifier son profil, épingler ou supprimer ses posts.

### Modération

- Masquer, bloquer, signaler un post ou un compte ; mots masqués ; réglages
  des étiquettes.

### Compte

- Connexion OAuth dans le navigateur ; Tsubame ne voit pas le mot de passe.
  Session gardée dans le trousseau.
- Client OAuth publié pour les paquets
  (`https://docteurscience.github.io/Tsubame/oauth/client-metadata.json`).

### Accessibilité et langues

- Noms accessibles, navigation au clavier, cibles de 44 px en mobile,
  vérifiés automatiquement par AT-SPI.
- Interface en français, traduction anglaise complète.

### Paquets

- Flatpak (runtime GNOME 51) et Snap (core24, extension GNOME), construits
  par GitHub Actions sur `main`, les tags `v*` et à la demande.
