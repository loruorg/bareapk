# Scripts for real apps

Each script uses one app from [F-Droid](https://f-droid.org) as a person would. Its name is the package of the app. The APKs are not in this repository.

```bash
export BAREAPK_IMAGE=/path/to/image
cargo xtask apps /path/to/apks                    # all scripts
cargo xtask apps /path/to/apks vault --only-scripts   # apps with this in their name, nothing measured
cargo xtask apps /path/to/apks --start '{"software_graphics":true}'   # OpenGL without the graphics card
cargo xtask apps /path/to/apks --device pixel.json   # the apps see this phone
cargo xtask apps /path/to/apks vault --only-scripts --go-on   # all lines that fail, for the author of a script. It waits 5 s in place of 30
cargo xtask apps /path/to/apks --scripts tests/package --only-scripts   # the short scripts that try a release
cargo xtask apps /path/to/apks tldr glxy --long 130   # no script: the apps work for 130 seconds without a rest
```

The program for browsers runs the same scripts in Node. Its platform folder has the program as `bareapk.wasm`:

```bash
BAREAPK_IMAGE=/path/to/web-image cargo xtask apps /path/to/apks twistcubee --only-scripts --session-program site/src/demo/host/node/session.ts
```

Its data are gone when the app ends, so a script that starts its app again finds nothing saved.

With `--session-program site/scripts/session-browser.ts` the app runs in the engine of the page in a headless Chromium. `BAREAPK_IMAGE` is then the folder that `site/scripts/demo-files.ts` has made, with its list as `parts.json`.

The first lines name the file at `https://f-droid.org/repo/` and its SHA-256:

```
# What the app is for.
apk com.example_1.apk
sha256 0123…
```

Then come files that the app finds in `/sdcard/Computer`, the pages of servers, and exceptions that a phone logs too. Lines with `|` are the content:

```
file notes/one.txt
| First line
tone music/a.wav 440 2000
song music/b.flac 440 2000 Title / Artist / Album
image photo.png 640 480
film video/b.mp4 320 180 5000
serve /feed.xml application/xml
| <link>{server}/one</link>
serve POST https://api.example.org/items application/json 201
| {"id": 7}
header ETag: "a"
late 500
mail rose@example.org Secret-1
letter
| From: Tulip <tulip@example.org>
| Subject: Bulbs
|
| Two hundred.
allow java.net.UnknownHostException
restless
```

`tone` makes a sound with a frequency and a length in milliseconds, `song` the same with texts and a cover, `image` a picture with a width and a height, and `film` a
video with sound that has all three. A page can have them too, with `|~ tone 440 2000`, `|~ image 640 480` or
`|~ film 640 480 2000` as its content. `|~ fragments 640 480 2000` is the same film as streaming servers have it. `|= iVBORw0K` adds bytes in Base64.

`mail` makes a mailbox at the host `mail.` and the part after the `@`: POP3 on port 995, or 110 without encryption, and SMTP on
port 465 or 587. `requests` shows what the app has sent.

Before each step, the runner waits up to 2.5 seconds until the app rests. `restless` is for an app that draws always, such as a game: after three steps without a
rest, the wait is 0.2 seconds. An app that draws next to nothing meanwhile stands still because the computer is busy, and gets up to 30
seconds.

The runner plays the servers of a script, also those with `https`, and the app reaches nothing else. A `wss://` address is a WebSocket that sends each line as a message. `serve ftp://files.example/docs/a.txt` is a file of a server that the app can also change. A page without a host belongs to `{server}`. With a question in its address (`/list?page=2`) it answers only requests that have each part of it. An answer takes 40 milliseconds, and `late 500` adds 500 to those of its page. An app whose script has no page is offline. `> start {"offline":false}` gives it the network of the computer.

The steps:

| Line | Meaning |
|---|---|
| `> tap text=Save` | an action of `docs/control.md`. Its main argument needs no name |
| `> type_text {"selector":"id=name","text":"Zoë"}` | the same with several arguments |
| `< "checked":true` | the answer has this text. A question is asked again for 5 seconds |
| `~ "text":"Zoë"` | the answer does not have it |
| `! "event":"toast","text":"Saved"` | this event comes after the last request |

Words that only the scripts have:

| Word | Meaning |
|---|---|
| `start`, `stop` | `start` takes the options of the driver as JSON. The data stays when the app starts again |
| `ended` | waits up to a minute until the app has ended by itself |
| `gone SELECTOR` | waits until no view fits |
| `scroll_to SELECTOR` | scrolls the largest list until the view is there |
| `swipe_left SELECTOR` | a finger over the view, also `swipe_right`, `swipe_up`, `swipe_down` |
| `tap_in {"selector":"id=board","x":0.5,"y":0.8}` | taps a part of a view that draws its parts itself |
| `clear SELECTOR` | taps a text field and deletes its text |
| `set_theme dark`, `set_theme light` | |
| `picture NAME` | writes the screen and its views to `target/apps` |
| `colors {"least":50}` | waits until the screen has at least so many colors, for apps without views. `ms` changes the patience of 5 seconds |
| `pixel 540 1130 #00ff00` | waits until the pixel at this place has about this color |
| `rate {"ms":2000,"least":50}` | counts the pictures of 2 seconds. The answer has pictures and processor time for one second, and the memory |
| `read_file NAME` | content of a file in the shared folder |
| `folder NAME` | makes a folder in the data of the app, before its start or after `stop` |
| `fetch SELECTOR` | loads the `http` address of the app's server that a view shows. `path` is added to it |
| `requests` | what the web server was asked: first line and body of each request |
| `wait {"ms":500}` | only for apps that show something for a fixed time |

`target/apps` also gets the log of each app and, in `*.steps.txt`, each request with its answer. With `--go-on`, the views follow each step there.

With `--long`, an app starts without a network and gets a touch when it draws little. It fails when it crashes before the time is over. The line of
each app has its pictures for one second, the share of the time in which it stood still, and its memory after a third of the time and at the end.
With `--strict`, more than half of the time without pictures is a failure too, because then the run proves nothing.

A script checks what a phone would show. It fails too when the log has an exception that no `allow` line names.
