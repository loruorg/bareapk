---
title: Use an app in a window
description: What the mouse, the keyboard and the window of an app do with bareapk run.
order: 2
---

`bareapk run app.apk` opens the app in a window. The app gets the whole inside of it. There is no phone frame, status bar or
navigation bar.

## Size

The screen of the app has the size of the window, so each pixel of the app is one pixel of your screen. When you change the size
of the window, the app gets a new layout, as on a tablet with free windows. An app that only works upright or sideways turns the
window.

Zoom and a screen with another scale give the app another density. Its activities start again for that, as on a phone. Many games
end when that happens, so a running game keeps its density until its next start, and the window scales the picture.

With `--size 1080x2400` or `--density 420` the screen keeps that size and the window scales the picture.

The window has the name of the app. `--title "Notes of Ada"` gives it another one, which helps when you run an app twice with two
profiles.

The app has the light or dark theme and the language of your system. `--dark`, `--light` and `--locale` choose another one.

BareAPK keeps the place, the size and the zoom of the window for each profile.

## Libraries on Linux

A window needs X11 or Wayland, and the library `libxkbcommon`. With X11 it also needs `libxkbcommon-x11`, `libXcursor` and
`libXi`. Most desktops have them. If one is missing, `bareapk run` ends and names the packages to install. With `--headless` an
app needs none of them.

## Refresh rate

The app draws a picture for each refresh of your screen, as on a phone. On a screen with more than 185 refreshes in a second it
draws one for each second or third refresh.

With `device` the app sees the rate of that phone. An app on a phone with 120 pictures in a second draws 60 on a screen with 60. An
app on a phone with 60 draws 60 on a screen with 120, and 72 on one with 144, because each picture stays for the same time.

## Mouse, trackpad and touch screen

| You do | The app gets |
|---|---|
| Press the left button and drag | a finger |
| Press the right button | Back |
| Move without a button | the mouse above the views |
| Turn the wheel or scroll on a trackpad | the wheel of a mouse |
| Pinch on a trackpad, or turn the wheel with Ctrl | two fingers |
| Touch a touch screen | up to 10 fingers |

A game can take the mouse for itself, for example to look around. The pointer is not on the screen then, and all buttons go to the
game. Change to another window with the keyboard to get the mouse back.

## Links and signing in

Links that the app opens go to your browser. As on a phone, the app pauses until you use it again.

Many apps sign you in on a page in the browser. At the end the page sends you back to the app, and your browser asks if it may open
it. For this, BareAPK adds the link schemes of the app to your system when the app opens its first page, and removes them when
the app ends. A scheme that another program has stays with that program.

A few pages end at a web address instead. Copy that address from the browser and give it to the app:

```sh
bareapk open 'https://example.com/signed-in?code=5'
```

## Keyboard

Text goes to the text field that has the focus, with the layout, the dead keys and the input methods of your system. Everything
else goes to the app as a key. Esc is Back. On a Mac, Command is Ctrl for the app, so Command+C copies.

The window keeps these keys for itself:

| macOS | Windows and Linux | Action |
|---|---|---|
| F11 or Ctrl+Command+F | F11 | Full screen on or off |
| Command and +, - or 0 | Ctrl and +, - or 0 | Larger, smaller or normal contents |
| Shift+Command+R | Ctrl+Shift+R | Turn the window |
| Option+Arrow | Alt+Arrow | Tilt the device, in games that are steered this way |
| Shift+Command+M | Ctrl+Shift+M | Scale the picture, or let the app follow the window |
| Command+W | Alt+F4 | Close |

## Sound

The app plays through the loudspeaker of your system. `--mute` turns that off. With `--headless` the app is silent unless you
add `--sound`.

On a busy computer the sound can break off. BareAPK then keeps more of it ready, writes one line into the log of the app, and
counts the gaps as `sound_gaps` in `stats`. On Linux the service `rtkit` lets the sound go before other programs.

An app that records gets silence. With `--microphone` it hears the microphone of your computer, if it has the permission to
record.

## Clipboard and files

The app and your system have one clipboard. The app sees your text when its window gets the focus.

Drop an APK on the window to open that app too. Other files go to the folder of `--share`, which the app sees as
`/sdcard/Computer`.

Songs, films and pictures in that folder are in the library of the phone too. A music player finds the songs by title, artist and
album, as the files name them, and with their covers.

With `--notifications` your system shows the notifications of the app.

When you go back from the first screen, the window is minimized and the app goes on. When you close the window, the app has 3 seconds to save its state.
