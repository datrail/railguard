# check=skip=InvalidDefaultArgInFrom
# A WireMock stub with its mappings baked in, since Cloud Run mounts no local
# folder. The build context is the mappings folder; session.sh passes the
# image e2e/stubs.yml pins.
# No default, so the pin stays in stubs.yml alone.
ARG WIREMOCK
FROM ${WIREMOCK}
COPY . /home/wiremock/mappings/
