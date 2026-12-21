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

The sender needs Vulkan Video H.264 encoding and the receiver needs H.264 decoding. Allow UDP 5006 for discovery and UDP 5004 for streaming and feedback.

## ~~Requirements~~ Recommendations
Use the same version on both computers, not yet implemented version checking.

## Build

Install stable Rust, CMake and a C++ toolchain. On Windows use MSVC(don't you dare install it) with the Windows SDK or MinGW-w64 with GCC, G++, windres and mingw32-make.

Windows builds use PowerShell(oh god) to fetch Virtual Display Driver ([x64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/24.12.24), [ARM64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)) into Cargo's build directory, verify its SHA-256 and embed it in the EXE. The first virtual session uses Windows tar.exe to unpack it offline. See the [driver license](VirtualDisplayDriver.LICENSE).

On Ubuntu 24.04 with PipeWire and a working ScreenCast portal, install the build dependencies. Adwaita is optional.

(Ubuntu just as usual example, *i use arch btw*, but i don't remember which garbage i already installed, so i just tested & built it on fresh wsl)
```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libvulkan1
```

Run `cargo run --release` from the project directory.

Ports, timeouts and video settings are in [config.rs](src/config.rs).
