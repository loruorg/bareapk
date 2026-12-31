/**
 * What is in the first window of the start page: a film that is named as one, the demo, or the frame of the demo with an
 * engine that only pretends. The last one is for work on the page, and only the development server shows it, at /frame/demo.
 */
export type Mode = "recording" | "engine" | "stand-in";

export const mode: Mode = "recording";
