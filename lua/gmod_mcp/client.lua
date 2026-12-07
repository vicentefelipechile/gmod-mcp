-- =========================================================================================================
-- In-game client test actions; all calls originate from the authenticated local MCP bridge
-- =========================================================================================================
gmod_mcp_client = gmod_mcp_client or {}
local client = gmod_mcp_client
local capture_pending = false
local capture_result
local movement
local buttons

local gameplay_buttons = {
    attack = IN_ATTACK, attack2 = IN_ATTACK2, use = IN_USE,
    reload = IN_RELOAD, duck = IN_DUCK, jump = IN_JUMP,
    sprint = IN_SPEED, walk = IN_WALK
}

-- =========================================================================================================
-- UI inspection and interaction
-- =========================================================================================================
local function describe_panel(panel, depth, budget)
    if not IsValid(panel) or budget.count >= 150 then return nil end
    budget.count = budget.count + 1
    local x, y = panel:LocalToScreen(0, 0)
    local result = {
        class = panel:GetClassName(),
        name = panel:GetName(),
        x = x, y = y, width = panel:GetWide(), height = panel:GetTall(),
        visible = panel:IsVisible()
    }
    if panel.GetText then result.text = string.sub(tostring(panel:GetText()), 1, 256) end
    if depth > 0 then
        result.children = {}
        for _, child in ipairs(panel:GetChildren()) do
            if budget.count >= 150 then break end
            local info = describe_panel(child, depth - 1, budget)
            if info then result.children[#result.children + 1] = info end
        end
    end
    return result
end

function client.ui_tree()
    local roots = {}
    local budget = { count = 0 }
    for _, panel in ipairs(vgui.GetWorldPanel():GetChildren()) do
        if panel:IsVisible() then
            roots[#roots + 1] = describe_panel(panel, 4, budget)
        end
    end
    local focused = vgui.GetKeyboardFocus()
    return { panels = roots, focused = IsValid(focused) and focused:GetClassName() or nil,
        truncated = budget.count >= 150, screen = { width = ScrW(), height = ScrH() } }
end

function client.click(x, y, button)
    assert(x >= 0 and x < ScrW() and y >= 0 and y < ScrH(), "coordinates outside screen")
    assert(button == "left" or button == "right", "button must be left or right")
    input.SetCursorPos(x, y)
    gui.InternalCursorMoved(x, y)
    local key = button == "left" and MOUSE_LEFT or MOUSE_RIGHT
    gui.InternalMousePressed(key)
    gui.InternalMouseReleased(key)
    local panel = vgui.GetHoveredPanel()
    return { x = x, y = y, hovered = IsValid(panel) and panel:GetClassName() or nil }
end

function client.type_text(text)
    local panel = vgui.GetKeyboardFocus()
    assert(IsValid(panel) and panel.SetText and panel.GetText, "focus a text entry before typing")
    panel:SetText(panel:GetText() .. text)
    return { text = panel:GetText() }
end

function client.key(key)
    assert(type(key) == "string" and key:match("^[a-zA-Z0-9_]+$"), "invalid key name")
    local code = _G["KEY_" .. string.upper(key)]
    assert(type(code) == "number", "unknown KEY enum")
    gui.InternalKeyCodePressed(code)
    gui.InternalKeyCodeTyped(code)
    gui.InternalKeyCodeReleased(code)
    return { key = key }
end

-- =========================================================================================================
-- Render capture and player controls
-- =========================================================================================================
function client.request_screenshot()
    assert(not capture_pending and not capture_result, "screenshot already pending")
    capture_result = nil
    capture_pending = true
    return { pending = true }
end

function client.take_screenshot(offset)
    local result = capture_result
    if not result then return { pending = capture_pending } end
    if result.error then capture_result = nil return result end
    local data = string.sub(result.data, offset, offset + 11999)
    local done = offset + 12000 > #result.data
    if done then capture_result = nil end
    return { data = data, done = done }
end

function client.cancel_screenshot()
    capture_pending = false
    capture_result = nil
    return { cancelled = true }
end

hook.Add("PostRender", "gmod_mcp_capture", function()
    if not capture_pending then return end
    capture_pending = false
    local ok, data = pcall(render.Capture, {
        format = "jpeg", quality = 75, x = 0, y = 0, w = ScrW(), h = ScrH()
    })
    if ok and data then
        capture_result = { data = util.Base64Encode(data, true), width = ScrW(), height = ScrH() }
    else
        capture_result = { error = tostring(data or "render.Capture returned nil (menu open?)") }
    end
end)

function client.move(forward, side, seconds, jump)
    assert(seconds > 0 and seconds <= 10, "duration must be between 0 and 10 seconds")
    assert(math.abs(forward) <= 10000 and math.abs(side) <= 10000, "movement out of range")
    movement = { forward = forward, side = side, jump = jump, until_time = RealTime() + seconds }
    return { duration = seconds, forward = forward, side = side, jump = jump }
end

function client.stop()
    movement = nil
    buttons = nil
    return { stopped = true }
end

function client.press(actions, seconds)
    assert(type(actions) == "table" and #actions > 0 and #actions <= 8, "1-8 buttons required")
    assert(seconds > 0 and seconds <= 10, "duration must be between 0 and 10 seconds")
    local selected = {}
    for _, name in ipairs(actions) do
        assert(gameplay_buttons[name], "unknown gameplay button: " .. tostring(name))
        selected[#selected + 1] = gameplay_buttons[name]
    end
    buttons = { keys = selected, until_time = RealTime() + seconds }
    return { buttons = actions, duration = seconds }
end

hook.Add("StartCommand", "gmod_mcp_movement", function(cmd)
    local now = RealTime()
    if movement and now >= movement.until_time then movement = nil end
    if buttons and now >= buttons.until_time then buttons = nil end
    if movement then
        cmd:SetForwardMove(movement.forward)
        cmd:SetSideMove(movement.side)
        if movement.jump then cmd:AddKey(IN_JUMP) end
    end
    if buttons then
        for _, key in ipairs(buttons.keys) do cmd:AddKey(key) end
    end
end)

function client.state()
    local player = LocalPlayer()
    if not IsValid(player) then return { connected = false } end
    local pos = player:GetPos()
    local ang = player:EyeAngles()
    return {
        connected = true, map = game.GetMap(), health = player:Health(),
        position = { x = pos.x, y = pos.y, z = pos.z },
        view = { pitch = ang.p, yaw = ang.y },
        weapon = IsValid(player:GetActiveWeapon()) and player:GetActiveWeapon():GetClass() or nil,
        cursor = { input.GetCursorPos() }, movement_active = movement ~= nil,
        buttons_active = buttons ~= nil
    }
end

function client.look(pitch, yaw)
    assert(pitch >= -89 and pitch <= 89 and yaw >= -360 and yaw <= 360, "invalid view angle")
    local player = LocalPlayer()
    assert(IsValid(player), "not in game")
    player:SetEyeAngles(Angle(pitch, yaw, 0))
    return { pitch = pitch, yaw = yaw }
end
