# koshmar-multiplayer

Online co-op mod for **Koshmar: The Last Reverie Playtest** (UE 5.8.3), by Amir Ali ([zeroiq.site](https://zeroiq.site)).

Uses Steam's built-in P2P networking (Valve SDR) so you don't need port forwarding or a dedicated server. Direct UDP also works for LAN, Radmin, or ZeroTier.

## Install

1. Download `version.dll` from the **Releases** tab. Both players need it.
2. In Steam, right-click **Koshmar: The Last Reverie Playtest** -> **Manage** -> **Browse local files**.
3. Open `Nightmare\Binaries\Win64\` and drop `version.dll` next to `koshmar.exe`.

To uninstall, delete `version.dll`. None of the original game files are modified.

> **Windows 11 error `0x11C7` ("An Application Control policy has blocked this file"):**
> Windows 11 Smart App Control blocks unsigned mod DLLs downloaded from the internet.
> 1. First try right-clicking `version.dll` -> **Properties** -> check **Unblock** -> **Apply**.
> 2. If it still won't launch, turn off Smart App Control:
>    - Press the **Windows key** and open **Windows Security**.
>    - Click **App & browser control**.
>    - Click **Smart App Control settings**.
>    - Select **Off** (note: Windows warns you can't turn Smart App Control back on without resetting Windows).
>    - Launch the game again from Steam.

## How to play together

Launch the game through Steam and press `F9` to open the console.

**Host:**
1. Type `host steam` and press Enter.
2. Copy the `join steam <your_id>` line it prints and send it to your friend.
3. Load into a level (Continue or New Game).

**Friend:**
1. Paste the `join steam <host_id>` command into the `F9` console and press Enter.
2. Once connected, your game loads the host's map automatically.
3. Press `F5` (or type `tp`) to teleport next to each other.

## Commands and hotkeys

Console (`F9`):
- `host steam` : start hosting over Steam P2P
- `join steam <steamid64>` : join a friend's Steam P2P session
- `tp` : teleport to your friend
- `status` : check whether you are hosting or connected, ping, and current map
- `disconnect` : leave the session
- `host udp [port]` : host over direct UDP (default `27015`)
- `join udp <ip:port>` : join a LAN / direct IP host (`127.0.0.1:27015` for two windows on one PC)

Hotkeys:
- `F9` : open console
- `F1` : host Steam P2P
- `F2` : host UDP (`27015`)
- `F3` : join target saved in `koshmar_mp.ini`
- `F4` : disconnect
- `F5` : teleport to friend

## What works right now

- Steam P2P and Direct UDP connections (2+ players)
- Smooth movement, rotation, and action/combat animations (`PlayAnimMontage`)
- Automatic map follow when joining or changing levels
- Shared doors, locks, chests, and pickups
- Shared `NEnemyCharacter` positions, damage, and kills
- Still TODO: procedural rift seed sync (`BP_GameModeProceduralMap`)

## Building from source

Needs Rust (`x86_64-pc-windows-msvc`) and MSVC Build Tools.

```powershell
cargo test
cargo build --release
```

The compiled DLL is written to `target\release\version.dll`.

## License

MIT. Created by Amir Ali ([zeroiq.site](https://zeroiq.site)). See [LICENSE](LICENSE).
