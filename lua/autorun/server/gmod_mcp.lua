-- Carga el módulo binario de gmod-mcp. Toda la lógica vive en Rust.
-- The client autorun is sent automatically; its helper needs explicit registration.
if file.Exists("gmod_mcp/client.lua", "LUA") then
    AddCSLuaFile("gmod_mcp/client.lua")
end

local ok, err = pcall(require, "gmod_mcp")
if not ok then
	print("[gmod-mcp] no se pudo cargar el módulo: " .. tostring(err))
	return
end

-- El autorun se ejecuta en cada carga de mapa; re-registra el hook Think.
if gmod_mcp_install then
	gmod_mcp_install()
end
