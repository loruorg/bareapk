# bareapk-vulkan

Vulkan for the machine code of Android apps in [BareAPK](https://bareapk.com).

The calls of an app go to the Vulkan of the computer in the same process. A 64-bit app has the same structures as a 64-bit computer, so most calls pass as
they are. This crate has its own functions for what differs on Android: instances, devices, surfaces and swapchains. The pictures of a swapchain go to a
`Window` that the caller gives.

Without a Vulkan on the computer, or without a graphics card, `Vulkan::open` gives `None` or a Vulkan without devices, as on a phone without a driver.
