# A session of Appium

`session.mjs` starts the server of Appium and controls PriceGrab, an app from [F-Droid](https://f-droid.org/packages/com.mablanco.pricegrab/), as a person who
tests it would: fields, text, scrolling, a picture, a turned screen, the clipboard, and the end and the next start of the app. It needs Node and
an Android SDK with `adb` in `ANDROID_HOME`.

```bash
npm ci
curl -O https://f-droid.org/repo/com.mablanco.pricegrab_18.apk
node session.mjs /path/to/bareapk com.mablanco.pricegrab_18.apk out --image /path/to/platform-files
```

What comes after the folder for results goes to `bareapk run`. The folder gets a picture and the logs of the app and of Appium. The program says for each
step how long it took, and ends with 1 when a step has failed.
