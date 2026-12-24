-- Precheck metadata with the Host-local Alderson sidecar over its Unix socket.
-- Only method, path (without query), route domain and the verified client IP
-- cross the socket; headers, cookies and bodies never reach the scorer.

local SOCKET = "unix@/basedef-inspect/check.sock"

local function url_encode(value)
    return (string.gsub(value, "[^A-Za-z0-9_.~-]", function(byte)
        return string.format("%%%02X", string.byte(byte))
    end))
end

local function alderson_check(txn, mode, domain)
    -- Fail open by default; only a completed verdict overwrites this.
    txn:set_var("txn.alderson", "unavailable")

    local enforce = mode == "enforce"
    if type(domain) ~= "string" or (mode ~= "shadow" and not enforce) then
        return
    end

    local client = txn:get_var("txn.client")
    local method = txn.f:method()
    local path = txn.f:path()
    if type(client) ~= "string" or client == ""
        or type(method) ~= "string" or type(path) ~= "string" then
        return
    end

    local query = "method=" .. url_encode(method)
        .. "&path=" .. url_encode(path)
        .. "&route=" .. url_encode(domain)
        .. "&client=" .. url_encode(client)
    local endpoint = enforce and "/enforce?" or "/shadow?"

    -- A fresh HTTPClient per request (it is never reusable). HTTPClient sends
    -- only its own Host/Accept/User-Agent headers and no body.
    local httpclient = core.httpclient()
    local ok, response = pcall(httpclient.get, httpclient, {
        url = "http://127.0.0.1" .. endpoint .. query,
        dst = SOCKET,
        timeout = enforce and 85 or 15,
    })
    if not ok or type(response) ~= "table" or type(response.status) ~= "number" then
        return
    end

    if response.status == 204 then
        txn:set_var("txn.alderson", "checked")
    elseif enforce and response.status == 403 then
        txn:set_var("txn.alderson", "blocked")
    end
    -- Return nothing so the HTTP action always continues unless parent blocks.
end

core.register_action("basedef_alderson", { "http-req" }, alderson_check, 2)
