-- Client side: a key mapping that opens a small NUI panel showing the player's points.

local open = false

local function setPanel(visible)
    open = visible
    SendNUIMessage({ type = 'panel', visible = visible, points = LocalPlayer.state.examplePoints or 0 })
    SetNuiFocus(visible, visible)
end

RegisterCommand('+examplepanel', function()
    setPanel(not open)
end, false)
RegisterCommand('-examplepanel', function() end, false)
RegisterKeyMapping('+examplepanel', 'Open the example panel', 'keyboard', Config.PanelKey)

RegisterNetEvent('example:pointAdded', function(points)
    SendNUIMessage({ type = 'points', points = points })
end)

RegisterNUICallback('close', function(_, cb)
    setPanel(false)
    cb({ ok = true })
end)
