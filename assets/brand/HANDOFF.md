# Consignes pour la session de développement

Ce dossier est le kit de marque Amana (symbole « soleil partagé », palette Terre v2). Il remplace tous les visuels provisoires du dépôt.

## À faire

1. Copier le dossier tel quel dans le dépôt, sous `assets/brand/`, en gardant `README.md` à sa racine.
2. **Android** : dans le module de l'application, remplacer les icônes de lancement existantes par le contenu de `assets/brand/android/res/` (fusionner avec `res/`, sans écraser les autres ressources). Vérifier que le manifeste pointe sur `@mipmap/ic_launcher` et `@mipmap/ic_launcher_round`, et supprimer les anciennes icônes devenues inutiles. `amana_colors.xml` peut servir au thème des vues.
3. **macOS** : remplacer l'`AppIcon.appiconset` du catalogue d'assets de l'application par `assets/brand/apple/macos/AppIcon.appiconset`.
4. **iPhone** : rien à brancher tant que l'application n'existe pas ; l'icône est prête dans `assets/brand/apple/ios/`.
5. **Interface web (ui/)**, si elle existe déjà : copier le contenu de `web/` dans le dossier public, référencer `favicon.svg`, `favicon.ico`, `apple-touch-icon.png` et `site.webmanifest` dans `index.html`, et importer `tokens/colors.css`.
6. **README du dépôt** : afficher `assets/brand/logo/logo-horizontal-light.svg` en tête.
7. Vérifier que les builds Android et macOS passent en CI, puis committer, par exemple :
   `feat(brand): add Amana brand kit and wire app icons`

## Points d'attention

- Ne pas recolorer ni retoucher les fichiers : le README du kit donne les règles d'usage et les contrastes mesurés.
- La police Outfit est sous licence SIL OFL 1.1, compatible avec la licence AGPL du dépôt ; garder `fonts/OFL-Outfit.txt` à côté des fichiers de police.
- Signaler tout fichier d'icône existant dont le rôle n'est pas clair plutôt que de le supprimer.
