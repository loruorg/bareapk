---
title: Appium
description: Test an app in BareAPK with Appium, as on a phone.
order: 7.5
---

[Appium](https://appium.io) works with an app in BareAPK as with a phone. You need its UiAutomator2 driver, and `adb` in the
Android SDK that `ANDROID_HOME` names:

```sh
npm install -g appium
appium driver install uiautomator2
```

Start the app with a port for `adb`, connect to it, and start the server of Appium:

```sh
bareapk run pricegrab.apk --headless --adb 5555
adb connect 127.0.0.1:5555
appium
```

This session types into two fields and takes a picture. It uses the Python client, `pip install Appium-Python-Client`:

```python
from appium import webdriver
from appium.options.android import UiAutomator2Options
from appium.webdriver.common.appiumby import AppiumBy

options = UiAutomator2Options()
options.udid = "127.0.0.1:5555"
options.app_package = "com.mablanco.pricegrab"

driver = webdriver.Remote("http://127.0.0.1:4723", options=options)
driver.implicitly_wait(10)
price, quantity = driver.find_elements(AppiumBy.CLASS_NAME, "android.widget.EditText")[:2]
price.send_keys("2.50")
quantity.send_keys("500")
print(price.text, quantity.text)
driver.save_screenshot("offers.png")
driver.quit()
```

Each app has its own port, so several sessions can run at the same time. Give each of them another `appium:systemPort`.

## What to know

- Appium clears the data of the app before a session. With `appium:noReset` it leaves the app as it is.
- A session without `appium:appPackage` uses the app that is open.
- Back on the first screen of the app leads to the home screen. The app waits behind it, and `mobile: activateApp` brings it back
  as it was.
- `mobile: terminateApp` ends the app and shows the home screen. `mobile: activateApp` opens it again with nothing left in its memory.
- When the app crashes, the session goes on, and the log of the app says why.
- When a session ends, the app stays open.
- With an app that has only 32-bit machine code, the server of Appium shares its process. A crash then ends the session, and after a
  session the app starts again and shows the same pages with their saved state.
- The window of the app can be behind another one or minimized during a session.
- There is no keyboard on the screen, as on a phone with a hardware keyboard. Maestro's `hideKeyboard` presses Back without a look, and
  that leaves the page, so take it out of your flows.
- Firefox has its pages in the view tree. Its pages move all the time, so set `waitForIdleTimeout`, or each question waits 10 seconds.
  Chromium gives its pages to the context `WEBVIEW_chrome` only, with a ChromeDriver of the same version.
- The parts of a page in a `WebView` are in the view tree, so you can find and tap them without a change of the context.
- A page that [a browser of your computer](web.md) shows also has the context `WEBVIEW_com.example.notes`. The app must be debuggable or
  call `WebView.setWebContentsDebuggingEnabled(true)`. Name a ChromeDriver for the version of that browser in
  `appium:chromedriverExecutable`.

## Other tools

[Maestro](https://maestro.dev) finds the app after `adb connect` and runs its flows as on a phone:

```sh
maestro --device 127.0.0.1:5555 test offers.yaml
```

Tests with Espresso and with Jetpack Compose run with [`am instrument`](adb.md#tests). Tools whose server starts with `app_process`,
such as `scrcpy`, do not work yet.
