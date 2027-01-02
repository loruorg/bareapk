# Design of bareapk.com

The phone is the skin, and the app is the fruit. The page takes the phone off in one strip, and the bare app stays in a normal
window. That is the only large motion. A second idea of the same size does not go on the page.

## Color

All colors are tokens in `src/styles/global.css`. Light and dark are the same fruit, turned inside out: flesh around a green phone,
or dark skin around a pink one.

| Token                                                | Use                                                |
| ---------------------------------------------------- | -------------------------------------------------- |
| `--ground`, `--ink`                                  | page and text                                      |
| `--ground-2`, `--ink-2`                              | the section with the other side of the fruit       |
| `--code`, `--mark-line`                              | code, and the line that runs now                   |
| `--body`, `--screen`, `--a`, `--b`, `--c`, `--glyph` | the phone, in `Stage.astro`                        |
| `--juice`, `--shade`                                 | shades of the inner and the outer side of the peel |

Pages for reading (`reading` in `Base.astro`) have the calm ground `--pith`. Text has a contrast of 4.5:1 or more.

## Type

Funnel Display for headings, Funnel Sans for text, Commit Mono for code. One headline fits on one line from 961 px on. Texts are at most
52 characters wide on the start page and 46rem in the docs.

## The peel

`src/peel/` draws it on a 2D canvas, without a library.

- `Skin.astro` is the only drawing of the phone. It is on the page before the script, and it is the texture of the strip.
- `strip.ts` cuts the phone into slanted bands and lays them out as one strip.
- `rope.ts` is the middle line of the coil: points with gravity, a floor and a stiffness.
- `coil.ts` winds the strip around that line and draws it in thin slices, the far side first.
- `peel.ts` moves the knife. `to(part)` goes to a part of the whole, `finish()` and `restore()` do it without motion.
- `stage.ts` connects it with the pointer, the scroll, the size of the page and the theme.

Rules:

- It moves only when something happens: the first look, a pull, a click, the scroll, or bytes of the demo. At rest it draws nothing.
- When a computer is too slow, it lowers its own sharpness.
- With reduced motion the app is bare from the start and the peel lies beside it.
- The peel never ends on text, on a button or on the app.

## Windows

`AppWindow.astro` has the buttons of the visitor's own system. Pictures and films in a window come from BareAPK, and the page names a
film as a recording. A window that has a close button closes at once.

## The phones

`Phones.astro` is the file of a phone with folds, and the phone that it describes. An open fold shows the page of the app that reads
it, so each value in the file is also in the picture. On a large screen the phone lies on the file. On a small one it stands behind
it, as in a pocket, and both are in view at the same time.

- `src/data/phones.json` has the values. The frame gets its size, its corners and the hole from them, and no frame copies a product.
- Names of makers are values of a field, and nothing else. No logo of a maker is on the page, also not as the icon of an app.
- The pictures come from BareAPK with the same file, in both themes.
- A new picture comes from above behind a slanted cut, as the peel goes. With reduced motion it is there at once.

## The demo

`src/demo/engine.ts` is the contract with the engine. `demo.ts` has one state at a time and one text for it. The bytes of the
download drive the knife, the start takes the rest, and the first picture lets the peel fall. `/frame/demo?demo=network` and the other names in
`stand-in.ts` show each state on the development server. No build has that page.

The first button runs the app of the page. "Open your own APK" is the quiet second way, and the phone takes a dropped file. Each file
that cannot run gets one sentence with the reason, and the page goes on. A browser that cannot run the demo, or that shows no 3D
picture, gets the recording, and the page names it as one.

`host/` and `parts.json` always come from the same step of the engine. The number of megabytes comes from that list.

## Motion elsewhere

Windows come out of one pile while the page scrolls. The rows of first screens pass each other with the scroll. Buttons move by
2 pixels. Nothing waits for an animation to be readable.
