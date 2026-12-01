# Sandbox image for TypeScript and JavaScript repositories.
FROM node:22-slim
RUN npm install --global vitest @stryker-mutator/core @stryker-mutator/vitest-runner c8 \
 && npm cache clean --force
USER node
