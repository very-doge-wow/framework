# My OpenHands Setup – Summary

*As of December 2026 · Goal: a self-hosted agentic coding setup as a cheaper alternative to Devin (OpenHands is cheaper).*

---

## Architecture overview

```
┌─────────────────────────────────────────────────┐
│                Docker container                  │
│           ghcr.io/openhands/agent-canvas         │
│                                                  │
│  ┌────────────┐ ┌───────────┐ ┌───────────────┐  │
│  │ Web        │ │  Agent    │ │  Automation   │  │
│  │ frontend   │ │  Server   │ │  backend      │  │
│  └────────────┘ └───────────┘ └───────────────┘  │
└──────────────┬───────────────────────────────────┘
               │ http://localhost:8000/canvas
        ┌──────┴──────┐         ┌──────────────┐
        │ Browser (UI)│         │ LLM API      │
        └─────────────┘         │ (OpenRouter) │
                                └──────────────┘
Volumes:
  ~/.openhands  → /home/openhands/.openhands  (configuration, keys, LLM profiles)
  ~/projects    → /projects                   (my projects, e.g. the video editor)
```

## Components

| Component | Purpose | URL / location |
|---|---|---|
| **Agent Canvas** | Open-source platform (MIT) bundling the Agent Server, the Automation backend and the web frontend | <https://docs.openhands.dev/openhands/usage/agent-canvas/setup> · GitHub: <https://github.com/OpenHands/OpenHands> |
| **OpenHands agent** | The active coding agent (autonomous: plans, codes, tests, opens PRs) | Chosen in *Settings → Agent*; can be swapped at any time through ACP |
| **ACP agent alternatives** | Claude Code, Codex, Gemini CLI, Pi, OpenCode – attached through the Agent Client Protocol (Pi and OpenCode only on local backends, which includes Docker) | <https://docs.openhands.dev/openhands/usage/agent-canvas/acp-agents> |
| **OpenRouter** | LLM provider with prepaid credits: one balance for all models. Inference is billed at the providers' list prices; OpenRouter charges a fee (5.5 % on the Standard plan) when credits are bought | <https://openrouter.ai> |
| **Claude Sonnet 5.x** | Default workhorse (1M context) | Everyday coding, bug fixes, features |
| **Claude Opus 5** | Escalation model (1M context) | Architecture, hard debugging, large refactors |

## Starting

We build a custom Agent Canvas image so that Rust and FFmpeg do not have to be set up again on every start.
The Dockerfile is in the Framework repository at `OpenHands/Dockerfile`. Build the image from the repository root with the tag `openhands-custom-image`:

```bash
docker build -f OpenHands/Dockerfile -t openhands-custom-image .
```

The image has to be built for the architecture it runs on (the FFmpeg build is made for the architecture of the build machine). Use `--platform` to build for another one.

Run it:

```bash
mkdir -p ~/projects
docker run -it --rm \
  -p 127.0.0.1:8000:8000 \
  -v ~/.openhands:/home/openhands/.openhands \
  -v ~/projects:/projects \
  openhands-custom-image
```

Then open **http://localhost:8000/canvas** in the browser.

**Running permanently (alternative):**

```bash
docker run -d --restart unless-stopped --name openhands \
  -p 127.0.0.1:8000:8000 \
  -v ~/.openhands:/home/openhands/.openhands \
  -v ~/projects:/projects \
  openhands-custom-image
```

The base image in the Dockerfile is pinned by digest, so updates of Agent Canvas do not arrive in the middle of your work. To update, change the digest on purpose and rebuild.

## Initial setup (first start only)

1. **Get the backend key** (generated automatically, stored in the volume):
   ```bash
   docker ps                                                     # container ID
   docker exec <CONTAINER> cat /home/openhands/.openhands/agent-canvas/api-key.txt
   ```
2. **Connect the backend**: the onboarding connects to the local backend (name "Local", `http://localhost:8000`). Enter the key when the UI asks for it.
3. **Choose the agent**: OpenHands (the default, with the most freedom in the choice of model).
4. **Configure the LLM** under *Settings → LLM*:
   - Select OpenRouter as the provider and enter the OpenRouter API key (top up $10–20 of credits once)
   - Profile 1 (default): Claude Sonnet 5.x
   - Profile 2 (hard tasks): Claude Opus 5
   - If a model is missing in the list, use the *Advanced* tab and enter its model ID with the `openrouter/` prefix (for example `openrouter/anthropic/claude-sonnet-5`)

> The setup data is stored in the volume `~/.openhands` and survives container restarts with the same mount. If the browser cache is empty, enter the key from `api-key.txt` again.

## Costs

Agent Canvas is self-hosted and free (MIT) and runs locally; you only pay for LLM usage through OpenRouter. OpenHands is cheaper than Devin.

Cost levers: Sonnet as the default, Opus only deliberately for architecture and hard tasks, in a fresh conversation. The cost of each request can be seen in the OpenRouter dashboard.

## Security rules

- Publish the port on localhost only: use `-p 127.0.0.1:8000:8000`. A plain `-p 8000:8000` publishes it on **all** network interfaces. Keep the backend key private.
- The agent runs inside the container. Mount only `~/projects` and `~/.openhands`, and no Docker socket or other host access without a reason. Note that the agent can read everything in the mounted folders, including the keys and settings in `~/.openhands`.
- For LAN or public exposure: set `LOCAL_BACKEND_API_KEY`, leave out `AGENT_CANVAS_ALLOW_LAN_SESSION_KEY`, and put a reverse proxy with TLS in front (see the VM / self-hosted installation guide in the OpenHands docs).
- `AGENT_CANVAS_ALLOW_LAN_SESSION_KEY=true` makes the UI connect without asking for the key. Use it only together with `-p 127.0.0.1:8000:8000`, because anyone who can reach the frontend can then get the key.
