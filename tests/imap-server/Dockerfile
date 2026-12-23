# Dovecot for the tests. Every username exists, the password is "test-password".
FROM debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends dovecot-imapd openssl && rm -rf /var/lib/apt/lists/*
RUN useradd --uid 5000 --home /srv/mail --create-home vmail
RUN openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /CN=imap.test \
    -addext subjectAltName=DNS:imap.test -addext basicConstraints=critical,CA:FALSE \
    -keyout /etc/dovecot/test.key -out /etc/dovecot/test.crt
COPY dovecot.conf /etc/dovecot/dovecot.conf
CMD ["dovecot", "-F"]
