# Scripts for real apps

Each script uses one app from [F-Droid](https://f-droid.org) as a person would. Its name is the package of the app. The APKs are not in this repository.

```bash
export BAREAPK_IMAGE=/path/to/image
cargo xtask apps /path/to/apks                    # all scripts
cargo xtask apps /path/to/apks vault --only-scripts   # apps with this in their name, nothing measured
```

The first lines name the file at `https://f-droid.org/repo/` and its SHA-256:

```
# What the app is for.
apk com.example_1.apk
sha256 0123…
```

Then come files that the app finds in `/sdcard/Computer`, pages of a web server, and exceptions that a phone logs too. Lines with `|` are the content. `{server}` stands for the address of the server, `{host}` for the same without `http://`:

```
file notes/one.txt
| First line
serve /feed.xml application/xml
| <link>{server}/one</link>
allow java.net.UnknownHostException
```

A line with `|=` adds bytes as Base64, and `|~ wave 440 2` a sound file (WAV) with a tone of 440 Hz and 2 seconds. A page can name
a method and a status: `serve PROPFIND /files application/xml 207`. The server is also a proxy: start the app with
`{"proxy":"{server}"}`, and `serve http://example.org/a` answers for that address.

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
| `gone SELECTOR` | waits until no view fits |
| `scroll_to SELECTOR` | scrolls the largest list until the view is there |
| `swipe_left SELECTOR` | a finger over the view, also `swipe_right`, `swipe_up`, `swipe_down` |
| `clear SELECTOR` | taps a text field and deletes its text |
| `set_theme dark`, `set_theme light` | |
| `picture NAME` | writes the screen and its views to `target/apps` |
| `read_file NAME` | content of a file in the shared folder |
| `requests` | what the web server was asked: first line and body of each request |
| `wait {"ms":500}` | only for apps that show something for a fixed time |

A script checks what a phone would show. It fails too when the log has an exception that no `allow` line names.
