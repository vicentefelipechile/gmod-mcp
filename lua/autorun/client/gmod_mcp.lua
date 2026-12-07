-- =========================================================================================================
-- Client MCP loader and development helpers
-- =========================================================================================================
local ok, err = pcall(require, "gmod_mcp")
if not ok then
    print("[gmod-mcp] client module failed: " .. tostring(err))
    return
end

include("gmod_mcp/client.lua")
if gmod_mcp_client_install then
    gmod_mcp_client_install()
end
