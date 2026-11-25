# Rust + unixODBC + each vendor's own Linux ODBC driver, for scripts/version-matrix.sh odbc runs.
# Only first-party sources: Debian, Microsoft, Oracle (MySQL, Instant Client), IBM, ClickHouse's GitHub.
FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends unixodbc unixodbc-dev odbc-postgresql odbc-mariadb libaio1 unzip curl gnupg \
 && curl -fsSL https://packages.microsoft.com/keys/microsoft.asc | gpg --dearmor -o /usr/share/keyrings/microsoft.gpg \
 && echo "deb [signed-by=/usr/share/keyrings/microsoft.gpg] https://packages.microsoft.com/debian/12/prod bookworm main" >/etc/apt/sources.list.d/mssql.list \
 && apt-get update && ACCEPT_EULA=Y apt-get install -y --no-install-recommends msodbcsql18 \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /opt
# Pinned by SHA-256 (taken 2026-11-25). Oracle's and IBM's URLs always serve their latest build, so when
# they publish a new one the check fails: re-hash, and re-run the matrix on the new driver.
RUN curl -fsSLo m.tgz https://cdn.mysql.com/Downloads/Connector-ODBC/26.10/mysql-connector-odbc-26.10.0-linux-glibc2.28-x86-64bit.tar.gz \
 && curl -fsSLo b.zip https://download.oracle.com/otn_software/linux/instantclient/instantclient-basic-linuxx64.zip \
 && curl -fsSLo o.zip https://download.oracle.com/otn_software/linux/instantclient/instantclient-odbc-linuxx64.zip \
 && curl -fsSLo d.tgz https://public.dhe.ibm.com/ibmdl/export/pub/software/data/db2/drivers/odbc_cli/linuxx64_odbc_cli.tar.gz \
 && curl -fsSLo c.zip https://github.com/ClickHouse/clickhouse-odbc/releases/download/v1.6.0.20261116/clickhouse-odbc-linux-Clang-UnixODBC-Release.zip \
 && printf '%s\n' \
    '0f49d6ff2aeeaadd99a0e873e035aaeb3d834ce521bdabe2060da2de51ae4935  m.tgz' \
    '4c17d54d57db68d7af54009e99e9871a9f068ca93cbf4d81f1a6606f5f28ea05  b.zip' \
    'c3bfe1379457ca83ae907823c3165077957e9bb50938192962ff91972135b44d  o.zip' \
    '77b754d19be2cd5c55f6feb8bd951c2b17aa6646289944855612c5a2ac555f55  d.tgz' \
    '619ce0f2c162875fcc549c9bfbf5d082699dfede8d7652e2a16d698afc3a1b39  c.zip' | sha256sum -c - \
 && tar xzf m.tgz && mv mysql-connector-odbc-* mysql-odbc \
 && unzip -q b.zip && unzip -qo o.zip && mv instantclient_* oracle \
 && tar xzf d.tgz \
 && mkdir clickhouse && unzip -q c.zip -d clickhouse && rm m.tgz b.zip o.zip d.tgz c.zip \
 && (cd clickhouse && for f in *.tar.gz; do [ -e "$f" ] && tar xzf "$f"; done; true)
ENV LD_LIBRARY_PATH=/opt/oracle
# Driver names as each vendor's installer registers them.
# MySQL's driver loads auth plugins (mysql_native_password, used by MySQL 5.7 and MariaDB) from its
# compiled-in prefix /usr/local/mysql, where the vendor's packages install it.
RUN reg() { printf '[%s]\nDriver=%s\n\n' "$1" "$2" >>/etc/odbcinst.ini; } \
 && mkdir -p /usr/local/mysql/lib && ln -s /opt/mysql-odbc/lib/plugin /usr/local/mysql/lib/plugin \
 && reg "MySQL ODBC 26.10 Unicode Driver" "$(ls /opt/mysql-odbc/lib/libmyodbc*w.so)" \
 && reg "Oracle 23 ODBC driver" "$(ls /opt/oracle/libsqora.so.* | head -1)" \
 && reg "IBM DB2 ODBC DRIVER" /opt/clidriver/lib/libdb2.so \
 && reg "ClickHouse ODBC Driver (Unicode)" "$(find /opt/clickhouse -name 'libclickhouseodbcw.so' | head -1)" \
 && cat /etc/odbcinst.ini && odbcinst -q -d \
 && ! grep -x 'Driver=' /etc/odbcinst.ini \
 && for l in $(sed -n 's/^Driver=//p' /etc/odbcinst.ini); do case $l in /*) ;; *) continue ;; esac; [ -f "$l" ] || { echo "missing $l"; exit 1; }; ldd "$l" | grep 'not found' && exit 1; true; done
