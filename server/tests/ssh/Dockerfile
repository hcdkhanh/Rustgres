# The SSH server of the tests. It makes all keys and certificates when it starts.
FROM alpine:3.23
RUN apk add --no-cache openssh-server-pam openssh-keygen openssl putty
COPY start.sh /start.sh
ENTRYPOINT ["sh", "/start.sh"]
