# HTTP service

[Guide](../../../docs/guides/http-service.md)

Run `spore serve` in this directory with TCP port 8080 free. From another terminal, run the following command.

```sh
curl -i -H 'Content-Type: application/json' -d '{"ready":true}' http://127.0.0.1:8080/echo/test
```

Expect HTTP 200 and `{"label":"test","value":{"ready":true}}`. Press Ctrl+C in the first terminal to stop the server.
