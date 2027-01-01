# AmericasM Converter

A free Windows program that turns FiveM cars, clothes, scripts and maps into resources for [AmericasM](https://americasm.tech).

**[Download the newest version](https://github.com/Vonsek/gta5-to-gta6-asset-converter/releases/latest)**

## How to use it

1. Download `AmericasM-Converter-<version>.zip`, unpack it and start `AmericasM-Converter.exe`.
2. Drop your mods on the window: folders, `.zip`, `.rar`, `.7z`, `.rpf` or loose files, one or several at once.
3. Press **Convert**, then **Open folder**.
4. Put the finished folder in your server's `resources` folder and add the line the program shows to `server.cfg`, for example `ensure [my_cars]`.

The last page lists what was left out and why. `report.txt` in the finished folder has all the details.

## What you need

- Windows 11. On Windows 10, unpack `.rar` and `.7z` files yourself first.
- Your own copy of GTA 6 on the same computer. Cars and clothes are built on the game's own files, and those are not included.
- An AmericasM server, 6.5 or later, and players with 6.5 or later: the finished models are locked and older versions cannot open them. For maps, turn on `map_objects` and `custom_object_models` in the server's settings.

## Good to know

- The converter works offline and sends nothing. Your own files are only read, never changed.
- What it makes is for AmericasM only. See the [terms](LICENSE.md).
- A map can be at most 1023 files. Split a larger one into smaller folders.
- Convert only mods that you may use, and follow their makers' terms.
- The [releases](https://github.com/Vonsek/gta5-to-gta6-asset-converter/releases) say what is new, what has been seen in the game and what has not.
- The program is not signed, so Windows may show a warning the first time you start it. `SHA256SUMS.txt` has the checksums.

There is also a version for the command line, `gta5-to-gta6-asset-converter-<version>-windows-x64.zip`.

## Source code

This page has the program, the guide and the news. The source code is not public. The source archives that GitHub adds to each release contain only this page.

## Credits

Made by Vonsek, with code by FynnIx. The licenses of the libraries inside are in [THIRD-PARTY.md](THIRD-PARTY.md). The typefaces Archivo and Overpass Mono are under the SIL Open Font License, which is in the download.
