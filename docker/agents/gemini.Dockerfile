# Agent image for the gemini_cli worker. Build from the repository root:
#   docker build -f docker/agents/gemini.Dockerfile -t attestmr-agent-gemini .
#
# The repository under change is trusted for the session (otherwise the CLI
# drops to prompting and edits nothing headless), which would also load its
# .gemini/ settings: MCP servers, hooks, extensions and skills. System
# settings merge last and are only read from a root-owned directory, so this
# file turns those off where the repository cannot override it.
FROM node:22-slim
ARG GEMINI_CLI_VERSION=0.71.1
RUN npm install --global "@google/gemini-cli@${GEMINI_CLI_VERSION}" \
 && npm cache clean --force
COPY docker/agents/gemini-system-settings.json /etc/gemini-cli/settings.json
RUN chmod 0644 /etc/gemini-cli/settings.json
USER node
