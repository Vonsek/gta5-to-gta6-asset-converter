# Example: a FiveM-style resource

Written the way a FiveM resource is written (`fxmanifest.lua`, `RegisterCommand`, `RegisterKeyMapping`, `Player(src).state`, `SendNUIMessage`, `fetch("https://" + GetParentResourceName() + "/close")`). Nothing in it is AmericasM-specific.

Run it:

1. Copy this folder to your server's `resources/` folder.
2. Add `ensure fivem-style-resource` to `server.cfg` (or `"fivem-style-resource"` to `enabled_resources` in `server.toml`).
3. Start the server. It writes `resource.toml` next to `fxmanifest.lua` and loads the resource.
4. In game: type `/point`, then press `F7` to see the count.

Check it without starting a server:

```powershell
americasm-assetconv fivem import .\resources\fivem-style-resource
```
