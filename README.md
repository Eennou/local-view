# Local View

Share one monitor and optional system audio between two computers on a trusted LAN. Runs on Windows and Linux (Wayland).

## Usage

1. On the viewing computer, choose **Receive → Start Receiving**.
2. On the sender, select the receiver and choose **Share Screen**. For sound, use the arrow next to the button and choose **Share Screen with audio**.
3. Pick the monitor before sharing on Windows or in the Wayland prompt on Linux.

F11 or double-click toggles fullscreen. Esc exits fullscreen.

On Wayland, check **Virtual Display** before sharing to request an extended desktop from the ScreenCast portal. This requires portal support. Local View requests the viewer size up to 3840 × 2160 (also in portrait). Some compositors keep a fixed resolution.

On Windows x64 or ARM64, select **Virtual Display** to extend your desktop onto the receiver. Approve the UAC prompt for each virtual session. Windows keeps the signed driver package, while the virtual device lasts only for the session. The sender selects the closest supported mode after the viewer stops resizing. An existing active Virtual Display Driver adapter must be stopped first.

Closing the player or pressing **Stop** tells the sender to stop. After two seconds without a reply, the sender shows **Reconnecting…** and keeps transmitting. If you close the player while offline, stop sharing on the sender too.

## Requirements

Use the same version on both computers. The sender needs Vulkan Video H.264 encoding and the receiver needs H.264 decoding. Allow UDP 5006 for discovery and UDP 5004 for streaming and feedback. Traffic is unencrypted.

## Build

Install stable Rust, CMake and a C++ toolchain. On Windows use MSVC with the Windows SDK or MinGW-w64 with GCC, G++, windres and mingw32-make.

Windows builds use PowerShell to fetch Virtual Display Driver ([x64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/24.12.24), [ARM64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)) into Cargo's build directory, verify its SHA-256 and embed it in the EXE. The first virtual session uses Windows tar.exe to unpack it offline. See the [driver license](VirtualDisplayDriver.LICENSE).

On Ubuntu 24.04 with PipeWire and a working ScreenCast portal, install the build dependencies. Adwaita is optional.

```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libvulkan1
```

Run `cargo run --release` from the project directory. Ports, timeouts and video settings are in [src/config.rs](src/config.rs).
