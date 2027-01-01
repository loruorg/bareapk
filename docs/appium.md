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
- `mobile: terminateApp` ends the app and shows the home screen. `mobile: activateApp` opens it again with nothing left in its memory.
- When a session ends, the app starts again and shows the same pages with their saved state.
- The parts of a page in a `WebView` are in the view tree. There is no `WEBVIEW` context for them yet.

## Other tools

The server of [Maestro](https://maestro.dev) works in the same way. Tools whose server starts with `app_process`, such as `scrcpy`, do not
work yet.
