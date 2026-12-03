# Sandbox image for PHP applications that need more extensions than the
# composer image has: intl, gd, soap, xsl, zip, bcmath, sodium, sockets, pcntl,
# ftp and the MySQL and Postgres PDO drivers, which Magento, Laravel,
# Symfony and Drupal projects commonly require.
FROM php:8.3-cli
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      git unzip libicu-dev libpng-dev libjpeg62-turbo-dev libfreetype6-dev \
      libxml2-dev libxslt1-dev libzip-dev libsodium-dev libpq-dev \
 && docker-php-ext-configure gd --with-freetype --with-jpeg \
 && docker-php-ext-install -j"$(nproc)" \
      bcmath ftp gd intl pcntl pdo_mysql pdo_pgsql soap sockets sodium xsl zip \
 && rm -rf /var/lib/apt/lists/*
COPY --from=composer:2 /usr/bin/composer /usr/bin/composer
RUN echo "memory_limit=2G" > /usr/local/etc/php/conf.d/attestmr.ini \
 && useradd --create-home --uid 1000 builder
USER builder
