-- Server side: a /point command that bumps a per-player counter kept in a state bag.

RegisterCommand('point', function(source)
    if source == 0 then
        print('run /point in game')
        return
    end
    local state = Player(source).state
    local points = (state.examplePoints or 0) + Config.PointsPerUse
    state:set('examplePoints', points, true)
    TriggerClientEvent('example:pointAdded', source, points)
end, false)

AddEventHandler('playerDropped', function()
    print(('player %s left'):format(GetPlayerName(source) or tostring(source)))
end)

exports('GetPoints', function(playerId)
    return Player(playerId).state.examplePoints or 0
end)
