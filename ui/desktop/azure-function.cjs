// Node.js 22, Azure Functions v4. Register at module load so each query is a
// separate HTTP trigger. Existing projects can call require("./pulse.cjs")().
const { app } = require("@azure/functions");


function required(key) {
  const value = process.env[key];
  if (!value) throw new Error("Missing configuration");
  return value;
}

module.exports = function register(standalone) {
  if (standalone) return install(standalone, "PULSE_PARAMS");
  for (const [key, value] of Object.entries(process.env)) {
    if (!/^PULSE_QUERY_[A-Z][A-Z0-9_]{0,99}$/.test(key)) continue;
    try {
      const query = JSON.parse(value);
      if (key !== "PULSE_QUERY_" + query.name.toUpperCase() ||
          !/^[A-Za-z][A-Za-z0-9_]{0,99}$/.test(query.name) ||
          !Array.isArray(query.parameters) || !query.parameters.every(p => /^p\d+$/.test(p)) ||
          !/^SELECT [a-zA-Z0-9_@.,()=<>* \r\n]+\nLIMIT [0-9]{1,5}( OFFSET [0-9]+)?$/.test(query.sql))
        throw new Error();
      install(query, "PULSE_PARAMS_" + query.name.toUpperCase());
    } catch {
      // A broken definition must not disable other triggers or disclose its values.
      console.error("Could not register PulseDB query", key);
    }
  }
};

function install({ name, sql, parameters, values: embedded }, parameterSetting) {
  app.http(name, {
    methods: ["GET"],
    authLevel: "function",
    handler: async () => {
      const headers = { "Cache-Control": "no-store" };
      try {
        const url = new URL(required("PULSE_DB_URL"));
        if (url.protocol !== "https:" || url.username || url.password ||
            url.pathname !== "/" || url.search || url.hash)
          throw new Error("Expected an HTTPS origin");
        const values = embedded ?? (parameters.length ? JSON.parse(required(parameterSetting)) : {});
        const params = {};
        for (const key of parameters) {
          if (!Object.hasOwn(values, key)) throw new Error("Missing binding");
          params[key] = values[key];
        }
        async function post(path, payload, token) {
          const response = await fetch(new URL(path, url), {
            method: "POST", redirect: "error", signal: AbortSignal.timeout(15000),
            headers: { "Content-Type": "application/json",
              ...(token ? { Authorization: "Bearer " + token } : {}) },
            body: JSON.stringify(payload),
          });
          if (!response.ok) throw new Error("PulseDB request failed");
          const result = await response.json();
          if (result.error) throw new Error("PulseDB rejected the request");
          return result;
        }
        const { token } = await post("/login", {
          user: required("PULSE_USER"), password: required("PULSE_PASSWORD"),
        });
        if (!token) throw new Error("No database session");
        try {
          const { ok } = await post("/api", { op: "sql", sql, params }, token);
          if (!Array.isArray(ok)) throw new Error("Expected rows");
          return { headers, jsonBody: ok };
        } finally {
          await post("/api", { op: "logout" }, token);
        }
      } catch {
        return { status: 502, headers, jsonBody: { error: "Query unavailable. Check the Function App configuration and PulseDB access." } };
      }
    },
  });
}
