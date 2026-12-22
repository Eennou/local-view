# Local View

Share monitor and system audio between two computers on a trusted LAN. Small portable executable on Windows and Linux (Wayland).

## Usage

1. On the viewing computer, choose **Receive → Start Receiving**.
2. (Windows) Pick the monitor before sharing
3. On the sender, select the receiver and choose **Share Screen**. For sound, use the arrow next to the button and choose **Share Screen with audio**.
4. (Linux) Pick the monitor in the Wayland prompt

F11 or double-click toggles fullscreen. Esc exits fullscreen.

On Wayland, check **Virtual Display** before sharing to request an extended desktop from the ScreenCast portal. This requires portal support. Local View requests the viewer size up to 3840 × 2160 (also in portrait). View limit is configurable in [config.rs](src/config.rs). Some compositors keep a fixed resolution.

On Windows x64 or ARM64(man, who are you??), select **Virtual Display** to extend your desktop onto the receiver. Approve the UAC prompt for each virtual session. Windows keeps the signed driver package, while the virtual device lasts only for the session. The sender selects the closest supported mode after the viewer stops resizing. An existing active Virtual Display Driver adapter must be stopped first.

Closing the player or pressing **Stop** tells the sender to stop. If you close the player while offline, stop sharing on the sender too.

# !! **TRAFFIC IS UNENCRYPTED** !!
Don't even think about using it on non-local or hostile networks. Well, I don't recommend even using it on local networks, but I am stupid enough to be ignorant. Nothing bad will not happen *probably*, but your stream will be seen by everyone. **Maybe I will add encryption later.**

## Requirements

Windows uses hardware H.264 encoding through Media Foundation and hardware decoding through Direct3D 11/DXVA. Windows N editions may need the Media Feature Pack. Linux uses VA-API and needs `libva`, `libva-drm`, and a compatible driver. The GPU and driver must support H.264 encoding on the sender and decoding on the receiver. Allow UDP 5006 for discovery and UDP 5004 for streaming and feedback.

## ~~Requirements~~ Recommendations
Use the same version on both computers, not yet implemented version checking.

## Build

Install stable Rust, CMake and a C++ toolchain. On Windows use MSVC(don't you dare install it) with the Windows SDK or MinGW-w64 with GCC, G++, windres and mingw32-make.

Windows builds use PowerShell(oh god) to fetch Virtual Display Driver ([x64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/24.12.24), [ARM64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)) into Cargo's build directory, verify its SHA-256 and embed it in the EXE. The first virtual session uses Windows tar.exe to unpack it offline. See the [driver license](VirtualDisplayDriver.LICENSE).

On Ubuntu 24.04 with PipeWire and a working ScreenCast portal, install the build dependencies. Adwaita is optional.

(Ubuntu just as usual example, *i use arch btw*, but i don't remember which garbage i already installed, so i just tested & built it on fresh wsl)
```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libva2 libva-drm2
```

Run `cargo run --release` from the project directory.

For a Linux application menu entry, install `local-view` in a directory on your `PATH`, copy `assets/io.localview.App.desktop` to `~/.local/share/applications/`, and copy `assets/icons/linux.png` to `~/.local/share/icons/hicolor/512x512/apps/io.localview.App.png`. Desktop shells use the installed icon for the application launcher and taskbar.

Ports, timeouts and video settings are in [config.rs](src/config.rs).
