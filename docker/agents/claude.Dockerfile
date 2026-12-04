# Agent image for the claude_code worker. Build from the repository root:
#   docker build -f docker/agents/claude.Dockerfile -t attestmr-agent-claude .
#
# The adapter's flags keep the repository's own Claude Code configuration
# (hooks, MCP servers, subagents, commands, CLAUDE.md) from loading; this
# image adds no settings of its own. Auto-update is off because the image,
# not the agent, decides which version runs.
FROM node:22-slim
ARG CLAUDE_CODE_VERSION=2.1.334
RUN apt-get update \
 && apt-get install -y --no-install-recommends git ca-certificates python3 \
 && rm -rf /var/lib/apt/lists/* \
 && npm install --global "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" \
 && npm cache clean --force
ENV DISABLE_AUTOUPDATER=1
USER node
