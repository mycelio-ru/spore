# Stock lookup agent

[Guide](../../../docs/guides/ai-agent.md)

Start a chat service that supports tool calls. The default configuration targets `Qwen` at `http://127.0.0.1:8001/v1/`. Adjust `base_url` and `model` if needed. No key is required by the local example.

Run `spore serve` from this directory. Check for `Called check_stock` and `Stock 37` in the log, followed by the model's answer. Press Ctrl+C to stop the server.
