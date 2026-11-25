# Rust + unixODBC + each vendor's own Linux ODBC driver, for scripts/version-matrix.sh odbc runs.
# Only first-party sources: Debian, Microsoft, Oracle (MySQL, Instant Client), IBM, ClickHouse's GitHub.
FROM rust:1-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends unixodbc unixodbc-dev odbc-postgresql odbc-mariadb libaio1 unzip curl gnupg \
 && curl -fsSL https://packages.microsoft.com/keys/microsoft.asc | gpg --dearmor -o /usr/share/keyrings/microsoft.gpg \
 && echo "deb [signed-by=/usr/share/keyrings/microsoft.gpg] https://packages.microsoft.com/debian/12/prod bookworm main" >/etc/apt/sources.list.d/mssql.list \
 && apt-get update && ACCEPT_EULA=Y apt-get install -y --no-install-recommends msodbcsql18 \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /opt
RUN curl -fsSL https://cdn.mysql.com/Downloads/Connector-ODBC/26.10/mysql-connector-odbc-26.10.0-linux-glibc2.28-x86-64bit.tar.gz | tar xz \
 && mv mysql-connector-odbc-* mysql-odbc \
 && curl -fsSLo b.zip https://download.oracle.com/otn_software/linux/instantclient/instantclient-basic-linuxx64.zip \
 && curl -fsSLo o.zip https://download.oracle.com/otn_software/linux/instantclient/instantclient-odbc-linuxx64.zip \
 && unzip -q b.zip && unzip -qo o.zip && rm b.zip o.zip && mv instantclient_* oracle \
 && curl -fsSL https://public.dhe.ibm.com/ibmdl/export/pub/software/data/db2/drivers/odbc_cli/linuxx64_odbc_cli.tar.gz | tar xz \
 && curl -fsSLo c.zip https://github.com/ClickHouse/clickhouse-odbc/releases/download/v1.6.0.20261116/clickhouse-odbc-linux-Clang-UnixODBC-Release.zip \
 && mkdir clickhouse && unzip -q c.zip -d clickhouse && rm c.zip \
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
