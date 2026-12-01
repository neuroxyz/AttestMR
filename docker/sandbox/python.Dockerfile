# Sandbox image for Python repositories: test, coverage, mutation and
# security tools preinstalled, so steps can run with the network off.
FROM python:3.13-slim
RUN pip install --no-cache-dir pytest pytest-timeout coverage cosmic-ray bandit \
 && useradd --uid 10001 --create-home sandbox
USER 10001
