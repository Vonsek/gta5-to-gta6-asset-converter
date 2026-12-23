-- A small FiveM-style resource. AmericasM reads this manifest without running it and writes
-- resource.toml next to it on server start (or run: americasm-assetconv fivem import <folder>).
fx_version 'cerulean'
game 'gta5'
lua54 'yes'

name 'fivem-style-resource'
author 'AmericasM examples'
description 'Example: a FiveM-style resource with a command, a key mapping, a state bag and a NUI page'
version '1.0.0'

shared_script 'config.lua'
server_script 'server.lua'
client_script 'client.lua'

ui_page 'html/index.html'
files {
    'html/index.html',
    'html/style.css',
    'html/script.js',
}
