// Lazy entry for the vendored VISI engine (DV-05b). Importing this module
// pulls the WebGL renderer + store into one async chunk, keeping the main
// bundle unchanged. Source: joshkim456/VISI@a33c7386 (MIT, vendored).
export { Visi } from '../vendor/visi/react/visi.tsx';
export { createVisi } from '../vendor/visi/core/state.ts';
