# Remote access

Keep the supervisor API on loopback. Use a separately administered trusted transport for remote access, with API authentication still required. Conductor does not establish a VPN, TLS tunnel or network access policy. Never expose its unauthenticated local transport directly to the Internet.

By default, browser origins are limited to local development/desktop origins, and API Hosts to loopback at the selected port. Operator-owned `<state>/http-access.json` can add exact deployment origins:

```json
{
  "https_origins": ["https://conductor.example.invalid"],
  "trusted_http_hosts": []
}
```

An HTTPS origin adds that exact Host and browser origin while retaining Secure session cookies. No wildcard, path, credential, query or fragment is allowed. Unknown fields and invalid/duplicate entries fail startup before listener/token changes. Restart the listener after a configuration change.

`trusted_http_hosts` is an explicit assertion that an external HTTP host is protected by a separately trusted transport. An entry such as `conductor.example.invalid:8788` permits only that exact Host/origin and relaxes Secure cookies only there. HTTP itself provides no encryption. Prefer HTTPS; no external hosts or cookie relaxation are enabled by default. Do not configure the same Host under both policies.

The Spark gateway (`edge-gateway`) forwards only its allowed API/tool routes. Bearer authentication, principal/grant scope and paired-session CSRF checks remain separate from CORS and Host filtering. Keep tokens, pairing material, local host policy and transport configuration in private runtime state. Backend restart rotates its local token; browser sessions must reconnect.

## Connect a Spark

`clatterforge-edge` is a stdio MCP server for Windows x64, macOS (Apple silicon and Intel) and Linux x86_64. Use it from a standalone CLI archive that includes Spark, or build it with `cargo +1.90.0 build --release --locked -p clatterforge-edge`. The main forge holds the repository, task state, approval policy and workers.

On the main forge, create an enrollment for the registered repositories the client needs. Start with the `inspect` operation to verify the connection.

```text
clatterforge --local --by operator spark create --display-name "Laptop Spark" --operations inspect --repositories "/path/to/checkout" --token-file spark.token
```

Copy the token file over a trusted channel to a private location readable by the MCP client's user. Configure the MCP client to launch the Spark executable directly over stdio. Use the URL of your configured trusted transport and the absolute path to the credential file. This example uses Windows paths. On macOS and Linux, use the absolute executable path without the `.exe` suffix.

```json
{
  "mcpServers": {
    "clatterforge-spark": {
      "command": "C:/Users/you/AppData/Local/Clatterforge/bin/clatterforge-edge.exe",
      "args": ["--main-url", "https://conductor.example.invalid", "--token-file", "C:/Users/you/private/spark.token"]
    }
  }
}
```

Run `conductor_capabilities` from the MCP client to verify that the enrollment reaches the forge. Use `clatterforge spark effective-permissions <client>` on the forge to inspect scope, or `clatterforge --local --by operator spark revoke <client> --reason "client retired"` to revoke access.

To change what an existing Spark may do, pass the complete new list. It applies to the client's next call and keeps the credential and repository scope:

```text
clatterforge --local --by operator spark set-operations <client> --operations inspect,attach
```

Operations are `inspect`, `submit`, `approve`, `reject`, `resume`, `cancel` and `attach`. `attach` lets a client leave reports, verdicts and notes on any task in its repositories, including tasks another client submitted. It cannot change or decide them.

To hand off work done outside Clatterforge, submit a task with backend `record-only-v1` and a `repository_id`, `objective` and `acceptance`. It is never approved, run or verified. It holds handoffs until `conductor_cancel_task` closes it, and closing it says nothing about whether the work was accepted.

Upgrade the main forge before the Sparks, and add `attach` only after both are upgraded. A main forge from before this operation cannot read an enrollment that has it and refuses every Spark until it is gone, so remove `attach` from all enrollments, revoked ones included, before you roll back.
