// The applications of the web interface. An application is a view over the file API of a space
// (no service of its own): to add one, write its component and list it here.
import Files from './views/Files.vue';
import Gallery from './views/Gallery.vue';

export const APPS = [
  { id: 'files', name: 'Files', icon: 'folder', component: Files },
  { id: 'gallery', name: 'Gallery', icon: 'gallery', component: Gallery },
];
