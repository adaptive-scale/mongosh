FROM mongodb/mongodb-enterprise-server:8.0-ubuntu2204
USER 0
RUN apt-get update -qq \
    && apt-get install -y --no-install-recommends libsasl2-modules-gssapi-mit \
    && rm -rf /var/lib/apt/lists/*
