//! Contexte **Library**: les fichiers de l'utilisateur, versionnés, chiffrés, partageables.
//!
//! # Principes
//!
//! - **Tout est un chunk.** Les données d'un fichier et les dossiers sont des objets
//!   chiffrés, identifiés par le hash de leur contenu chiffré. Seul le [`Head`], un petit
//!   pointeur signé, évolue.
//! - **Un [`Space`] est l'unité de partage.** Il possède une clé symétrique par époque.
//!   Partager un espace, c'est remettre ses clés à un membre par un [`Grant`] (enveloppe
//!   HPKE signée par le propriétaire).
//! - **Les dossiers forment un arbre de Merkle chiffré.** Modifier un fichier réécrit le
//!   chemin jusqu'à la racine (copie sur écriture); le reste est réutilisé. Chaque
//!   modification publie un nouveau `Head` chaîné au précédent: c'est l'historique.
//! - **Chaque chunk de fichier a sa propre clé aléatoire**, rangée dans le dossier qui le
//!   référence. Pas de chiffrement convergent: l'existence d'un fichier identique chez un
//!   autre membre ne fuit pas.
//!
//! # Limites actuelles
//!
//! - Un seul écrivain par espace (le propriétaire). Les lecteurs reçoivent un `Grant`.
//! - Retirer un lecteur ([`Space::revoke_reader`]) puis appeler [`Library::reseal_tree`]
//!   protège tout ce qui est publié ensuite. Ce que le lecteur retiré a déjà téléchargé,
//!   ou les clés de chunks qu'il a déjà lues, lui restent acquis.
//! - Les clés d'espace du propriétaire sont dérivées de son identité: les 24 mots suffisent
//!   à les retrouver ([`Space::recover`]).
//! - Pas encore de nettoyage des chunks orphelins ni de vérification d'ensemble (scrub).

mod error;
mod head;
mod manifest;
mod path;
mod service;
mod space;

pub use error::LibraryError;
pub use head::{Head, HeadBody, HeadStore, HeadStoreError, MemoryHeadStore};
pub use manifest::{ChunkRef, Directory, FileRecord, Node};
pub use path::SpacePath;
pub use service::{ChunkingConfig, EntryInfo, EntryKind, FileInfo, HeadInfo, Library};
pub use space::{Epoch, Grant, GrantBody, HistoryAccess, Rotation, Space, SpaceId, SpaceRole};
