#!/usr/bin/env bash
# Runs Datrix's live driver suites against every server version we claim to support, in Docker.
# Never more than MAX containers run at once (counting containers already running on the machine).
#
#   scripts/version-matrix.sh                 # every family
#   scripts/version-matrix.sh pg mysql        # some: pg mysql mariadb mssql oracle clickhouse db2 elastic opensearch
#   PG_VERSIONS="16 17" scripts/version-matrix.sh pg   # some versions (also MYSQL_, MARIADB_, MSSQL_, ...)
#
# Per version: native suite (contract + driver live tests), JDBC catalog suite (needs a JDK, see below),
# and ODBC through each vendor's own Linux driver, run in a container built from scripts/odbc-linux
# (plus the Windows "ODBC Driver 17/18 for SQL Server" when installed). PATHS="native jdbc odbc" picks
# which run. Results go to target/version-matrix/results.md, logs next to it. Containers are named dxv-*
# and removed afterwards; the ODBC runner container counts toward MAX.
#
# JDBC: the sidecar is run from source unless it was precompiled, which needs a JDK at build time
# (JAVA_HOME/bin/javac). DATRIX_TEST_JDBC_JAVA picks the java that runs it; JDBC jars come from Datrix's
# own driver store (installed through the app).
set -u
MAX=${MAX:-4}
PATHS=${PATHS:-native jdbc odbc}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT="$ROOT/target/version-matrix"
mkdir -p "$OUT"
RES="$OUT/results.md"
[ -f "$RES" ] || printf '| Family | Version | Path | Result |\n|---|---|---|---|\n' >"$RES"
JARS="${APPDATA:-$HOME/.local/share}/datrix/jdbc-drivers"
# Without a local JDK: compile the sidecar in a container first (see docs in build.rs), e.g.
#   docker run --rm -v "$PWD/crates/datrix-jdbc/sidecar:/src:ro" -v "$PWD/target/sidecar:/out" eclipse-temurin:21-jdk \
#     sh -c 'javac --release 11 -d /tmp/c /src/Sidecar.java && jar --create --file /out/sidecar.jar -C /tmp/c .'
[ -f "$ROOT/target/sidecar/sidecar.jar" ] && export DATRIX_SIDECAR_JAR="$ROOT/target/sidecar/sidecar.jar"
win() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
jar() { win "$(ls "$JARS/$1"/*/*.jar 2>/dev/null | grep -v slf4j | tail -1)"; }

trap 'docker rm -f $(docker ps -aq --filter name=^dxv-) >/dev/null 2>&1' EXIT
docker network create dxv-net >/dev/null 2>&1
want() { [[ " $PATHS " == *" ${1%% *} "* ]]; }
# The ODBC runner: the repo read-only, its own target and registry volumes, the servers by container name.
runner() { MSYS_NO_PATHCONV=1 docker run --rm --name dxv-runner --network dxv-net -v "$(win "$ROOT"):/src:ro" -w /src \
    -v dxv-cargo:/usr/local/cargo/registry -v dxv-target:/target -e CARGO_TARGET_DIR=/target "$@"; }

record() { echo "| $1 | $2 | $3 | $4 |" >>"$RES"; echo "  $1 $2 $3: $4"; }

# Runs `cargo test` with the given env assignments; records PASS/FAIL with the first failure line.
check() { # family version path log -- env... -- cargo args...
    local fam=$1 ver=$2 path=$3 log="$OUT/$1-$2-${3//[^a-zA-Z0-9.]/-}.log"; shift 3
    local envs=(); while [ "$1" != "--" ]; do envs+=("$1"); shift; done; shift
    want "$path" || return 0
    local cmd=(env "${envs[@]}")
    if [[ $path == "odbc linux"* ]]; then
        cmd=(runner); for e in "${envs[@]}"; do cmd+=(-e "$e"); done; cmd+=(datrix-odbc-linux)
    fi
    if "${cmd[@]}" cargo test --locked --no-fail-fast "$@" >"$log" 2>&1; then
        record "$fam" "$ver" "$path" "PASS"
    else
        record "$fam" "$ver" "$path" "FAIL: $(grep -m1 -E 'panicked|error(\[|:)' -A1 "$log" | tail -1 | cut -c1-160 | tr '|' '/')"
    fi
}

port() { docker port "$1" "$2" | head -1 | sed 's/.*://'; }

# Polls `probe` (run inside the container) until it succeeds or `secs` pass.
wait_ready() { # name secs probe...
    local n=$1 secs=$2; shift 2
    for _ in $(seq 1 $((secs / 5))); do
        docker exec "$n" sh -c "$*" >/dev/null 2>&1 && return 0
        [ "$(docker inspect -f '{{.State.Running}}' "$n" 2>/dev/null)" = true ] || return 1
        sleep 5
    done
    return 1
}

# Runs one family: each version gets a container; at most `per` (and the free slots) start together.
family() { # fam per start_fn test_fn versions...
    local fam=$1 per=$2 start=$3 test=$4; shift 4
    local vers=("$@")
    while [ ${#vers[@]} -gt 0 ]; do
        local running free batch=()
        running=$(docker ps -q | wc -l)
        free=$((MAX - running)); want odbc && free=$((free - 1)) # room for the runner
        [ $free -gt "$per" ] && free=$per
        [ $free -lt 1 ] && { echo "already $running containers running (max $MAX): stop some first"; exit 1; }
        batch=("${vers[@]:0:$free}"); vers=("${vers[@]:$free}")
        for v in "${batch[@]}"; do
            echo "== $fam $v: starting"
            docker rm -f "dxv-$fam-${v//[^a-zA-Z0-9]/-}" >/dev/null 2>&1
            # Docker Hub drops large pulls now and then ("EOF"): retry the start a few times.
            local ok=""
            for _ in 1 2 3 4; do
                "$start" "dxv-$fam-${v//[^a-zA-Z0-9]/-}" "$v" >"$OUT/$fam-$v-docker.log" 2>&1 && { ok=1; break; }
                docker rm -f "dxv-$fam-${v//[^a-zA-Z0-9]/-}" >/dev/null 2>&1
                sleep 5
            done
            [ -n "$ok" ] || record "$fam" "$v" "-" "image or start failed (see $fam-$v-docker.log)"
        done
        for v in "${batch[@]}"; do
            local n="dxv-$fam-${v//[^a-zA-Z0-9]/-}"
            docker inspect "$n" >/dev/null 2>&1 || continue
            echo "== $fam $v: testing"
            "$test" "$n" "$v"
            docker rm -f "$n" >/dev/null 2>&1
        done
    done
}

# ---- PostgreSQL: native + JDBC
pg_start() { docker run -d --network dxv-net --name "$1" -e POSTGRES_PASSWORD=datrix -e POSTGRES_DB=datrix -p 127.0.0.1::5432 "postgres:$2-alpine"; }
pg_test() {
    wait_ready "$1" 120 "psql -h 127.0.0.1 -U postgres -d datrix -c 'select 1'" || { record pg "$2" "-" "not ready"; return; }
    local p; p=$(port "$1" 5432)
    check pg "$2" native DATRIX_TEST_PG=127.0.0.1:$p -- -p datrix-postgres -p datrix-contract -p datrix-application
    check pg "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=postgresql|jdbc:postgresql://127.0.0.1:$p/datrix?sslmode=disable|postgres|datrix|$(jar postgresql)|org.postgresql.Driver" \
        "DATRIX_TEST_JDBC_URL=jdbc:postgresql://127.0.0.1:$p/datrix?sslmode=disable" "DATRIX_TEST_JDBC_JARS=$(jar postgresql)" -- -p datrix-jdbc live_
    check pg "$2" "odbc linux (psqlODBC)" "DATRIX_TEST_ODBC_ANY=Driver={PostgreSQL Unicode};Server=$1;Port=5432;Database=datrix;UID=postgres;PWD=datrix;" -- -p datrix-odbc live_any
}

# ---- MySQL / MariaDB: native + JDBC (MariaDB Connector/J for both, as the catalog ships)
my_start() { docker run -d --network dxv-net --name "$1" -e MYSQL_ROOT_PASSWORD=datrix -e MYSQL_DATABASE=datrix -p 127.0.0.1::3306 "mysql:$2"; }
maria_start() { docker run -d --network dxv-net --name "$1" -e MARIADB_ROOT_PASSWORD=datrix -e MARIADB_DATABASE=datrix -p 127.0.0.1::3306 "mariadb:$2"; }
my_test() { # name version family
    local fam=${3:-mysql}
    wait_ready "$1" 180 "(mariadb -h127.0.0.1 -uroot -pdatrix datrix -e 'select 1' || mysql -h127.0.0.1 -uroot -pdatrix datrix -e 'select 1')" || { record "$fam" "$2" "-" "not ready"; return; }
    local p; p=$(port "$1" 3306)
    check "$fam" "$2" native DATRIX_TEST_MYSQL=127.0.0.1:$p -- -p datrix-mysql -p datrix-contract -p datrix-application
    check "$fam" "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=mariadb|jdbc:mariadb://127.0.0.1:$p/datrix|root|datrix|$(jar mariadb)|org.mariadb.jdbc.Driver" -- -p datrix-jdbc live_catalog
    # Both vendors' drivers on both servers: Datrix offers whichever is installed for either.
    local d; for d in "MySQL ODBC 26.10 Unicode Driver" "MariaDB Unicode"; do
        check "$fam" "$2" "odbc linux (${d%% *})" "DATRIX_TEST_ODBC_ANY=Driver={$d};Server=$1;Port=3306;Database=datrix;UID=root;PWD=datrix;" -- -p datrix-odbc live_any
    done
}
maria_test() { my_test "$1" "$2" mariadb; }

# ---- SQL Server: JDBC + ODBC (installed Microsoft driver)
mssql_start() { docker run -d --network dxv-net --name "$1" -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD=Datrix_pass1 -p 127.0.0.1::1433 "mcr.microsoft.com/mssql/server:$2"; }
mssql_test() {
    wait_ready "$1" 240 "/opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa -P Datrix_pass1 -Q 'select 1' || /opt/mssql-tools/bin/sqlcmd -S localhost -U sa -P Datrix_pass1 -Q 'select 1'" || { record mssql "$2" "-" "not ready"; return; }
    local p; p=$(port "$1" 1433)
    local lcs="Driver={ODBC Driver 18 for SQL Server};Server=$1,1433;Database=master;UID=sa;PWD=Datrix_pass1;TrustServerCertificate=yes;"
    check mssql "$2" "odbc linux (Driver 18)" "DATRIX_TEST_ODBC_ANY=$lcs" "DATRIX_TEST_ODBC_MSSQL=$lcs" -- -p datrix-odbc live_
    check mssql "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=sqlserver|jdbc:sqlserver://127.0.0.1:$p;databaseName=master;encrypt=false|sa|Datrix_pass1|$(jar sqlserver)|com.microsoft.sqlserver.jdbc.SQLServerDriver" -- -p datrix-jdbc live_catalog
    want odbc || return 0
    local drv; drv=$(reg query 'HKLM\SOFTWARE\ODBC\ODBCINST.INI\ODBC Drivers' 2>/dev/null | grep -oE 'ODBC Driver [0-9]+ for SQL Server' | sort -V | tail -1)
    if [ -z "$drv" ]; then record mssql "$2" odbc "skipped: no Microsoft ODBC driver installed"; return; fi
    local cs="Driver={$drv};Server=127.0.0.1,$p;Database=master;UID=sa;PWD=Datrix_pass1;TrustServerCertificate=yes;"
    check mssql "$2" "odbc windows ($drv)" "DATRIX_TEST_ODBC_MSSQL=$cs" "DATRIX_TEST_ODBC_ANY=$cs" -- -p datrix-odbc live_
}

# ---- Oracle: JDBC (gvenzl images: XE 21c, Free 23ai/26ai)
ora_start() { docker run -d --network dxv-net --name "$1" -e ORACLE_PASSWORD=datrix -p 127.0.0.1::1521 "gvenzl/$2"; }
ora_test() {
    local p svc; p=$(port "$1" 1521); case $2 in oracle-xe*) svc=XEPDB1 ;; *) svc=FREEPDB1 ;; esac
    # healthcheck.sh passes before the SYSTEM password is reset (seen on XE 21), and a login inside the container
    # can work before the listener serves the host: wait for the image's own "ready" line, then a real login.
    local i; for i in $(seq 1 120); do docker logs "$1" 2>&1 | grep -q "DATABASE IS READY TO USE" && break; sleep 5; done
    wait_ready "$1" 600 "echo 'select 1 from dual;' | sqlplus -s -l system/datrix@//localhost/$svc | grep -q 1" || { record oracle "$2" "-" "not ready"; return; }
    sleep 20
    check oracle "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=oracle|jdbc:oracle:thin:@//127.0.0.1:$p/$svc|system|datrix|$(jar oracle)|oracle.jdbc.OracleDriver" -- -p datrix-jdbc live_catalog
    check oracle "$2" "jdbc backup" DATRIX_TEST_ORACLE="127.0.0.1:$p" DATRIX_TEST_ORACLE_DB="$svc" DATRIX_TEST_ORACLE_JAR="$(jar oracle)" -- -p datrix-backup --test live_schema oracle
    check oracle "$2" "odbc linux (Instant Client)" "DATRIX_TEST_ODBC_ANY=Driver={Oracle 23 ODBC driver};DBQ=$1:1521/$svc;UID=system;PWD=datrix;" -- -p datrix-odbc live_any
}

# ---- ClickHouse: JDBC (HTTP port)
ch_start() { docker run -d --network dxv-net --name "$1" -e CLICKHOUSE_PASSWORD=datrix -e CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1 --ulimit nofile=262144:262144 -p 127.0.0.1::8123 "clickhouse/clickhouse-server:$2"; }
ch_test() {
    wait_ready "$1" 120 "clickhouse-client --password datrix -q 'select 1'" || { record clickhouse "$2" "-" "not ready"; return; }
    local p; p=$(port "$1" 8123)
    local jars; jars="$(win "$(ls "$JARS"/clickhouse/*/clickhouse-jdbc-*.jar | tail -1)");$(win "$(ls "$JARS"/clickhouse/*/slf4j-api-*.jar | tail -1)")"
    check clickhouse "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=clickhouse|jdbc:clickhouse://127.0.0.1:$p/default|default|datrix|$jars|com.clickhouse.jdbc.ClickHouseDriver" -- -p datrix-jdbc live_catalog
    check clickhouse "$2" "odbc linux (clickhouse-odbc)" "DATRIX_TEST_ODBC_ANY=Driver={ClickHouse ODBC Driver (Unicode)};Host=$1;Port=8123;Database=default;UID=default;PWD=datrix;" -- -p datrix-odbc live_any
}

# ---- Db2: JDBC (heavy: one at a time, several minutes to start)
db2_start() { docker run -d --network dxv-net --name "$1" --privileged -e LICENSE=accept -e DB2INST1_PASSWORD=datrix -e DBNAME=datrix -e ARCHIVE_LOGS=false -e AUTOCONFIG=false -p 127.0.0.1::50000 "icr.io/db2_community/db2:$2"; }
db2_test() {
    wait_ready "$1" 1200 "grep -q 'Setup has completed' /database/config/db2inst1/sqllib/db2dump/DIAG0000/db2diag.log 2>/dev/null || su - db2inst1 -c 'db2 connect to datrix' | grep -q 'Database server'" || { record db2 "$2" "-" "not ready"; return; }
    local p; p=$(port "$1" 50000)
    check db2 "$2" jdbc DATRIX_TEST_JDBC_JAVA="${DATRIX_TEST_JDBC_JAVA:-java}" \
        "DATRIX_TEST_CAT=db2|jdbc:db2://127.0.0.1:$p/datrix|db2inst1|datrix|$(jar db2)|com.ibm.db2.jcc.DB2Driver" -- -p datrix-jdbc live_catalog
    check db2 "$2" "jdbc backup" DATRIX_TEST_DB2="127.0.0.1:$p" DATRIX_TEST_DB2_JAR="$(jar db2)" -- -p datrix-backup --test live_schema db2
    check db2 "$2" "odbc linux (IBM CLI)" "DATRIX_TEST_ODBC_ANY=Driver={IBM DB2 ODBC DRIVER};Hostname=$1;Port=50000;Database=datrix;Protocol=TCPIP;UID=db2inst1;PWD=datrix;" -- -p datrix-odbc live_any
}

# ---- Elasticsearch / OpenSearch: native (REST, security off, plain HTTP)
es_start() { docker run -d --network dxv-net --name "$1" -e discovery.type=single-node -e xpack.security.enabled=false -e ES_JAVA_OPTS="-Xms512m -Xmx512m" -p 127.0.0.1::9200 "elasticsearch:$2"; }
os_start() { docker run -d --network dxv-net --name "$1" -e discovery.type=single-node -e DISABLE_SECURITY_PLUGIN=true -e DISABLE_INSTALL_DEMO_CONFIG=true -e OPENSEARCH_JAVA_OPTS="-Xms512m -Xmx512m" -p 127.0.0.1::9200 "opensearchproject/opensearch:$2"; }
es_test() { # name version family
    local fam=${3:-elastic}
    wait_ready "$1" 180 "curl -sf localhost:9200/_cluster/health" || { record "$fam" "$2" "-" "not ready"; return; }
    check "$fam" "$2" native DATRIX_TEST_ELASTIC=127.0.0.1:$(port "$1" 9200) -- -p datrix-elastic live_
}
os_test() { es_test "$1" "$2" opensearch; }

cd "$ROOT" || exit 1
cargo test --locked --workspace --no-run >"$OUT/build.log" 2>&1 || { echo "build failed, see $OUT/build.log"; exit 1; }
if want odbc; then
    docker build -t datrix-odbc-linux scripts/odbc-linux >"$OUT/odbc-image.log" 2>&1 || { echo "ODBC image failed, see $OUT/odbc-image.log"; exit 1; }
    runner datrix-odbc-linux cargo test --locked -p datrix-odbc --no-run >"$OUT/odbc-build.log" 2>&1 || { echo "ODBC build failed, see $OUT/odbc-build.log"; exit 1; }
fi
for f in "${@:-pg mysql mariadb mssql oracle clickhouse db2 elastic opensearch}"; do for fam in $f; do
    case $fam in
        pg) family pg 4 pg_start pg_test ${PG_VERSIONS:-11 12 13 14 15 16 17 18} ;;
        mysql) family mysql 4 my_start my_test ${MYSQL_VERSIONS:-5.7 8.0 8.4 9} ;;
        mariadb) family mariadb 4 maria_start maria_test ${MARIADB_VERSIONS:-10.6 10.11 11.4 11.8 12} ;;
        mssql) family mssql 2 mssql_start mssql_test ${MSSQL_VERSIONS:-2017-latest 2019-latest 2022-latest 2025-latest} ;;
        oracle) family oracle 1 ora_start ora_test ${ORACLE_VERSIONS:-oracle-xe:18-slim oracle-xe:21-slim oracle-free:23-slim} ;;
        clickhouse) family clickhouse 4 ch_start ch_test ${CLICKHOUSE_VERSIONS:-24.8 25.3 25.8 26.3} ;;
        db2) family db2 1 db2_start db2_test ${DB2_VERSIONS:-11.5.9.0 latest} ;;
        elastic) family elastic 2 es_start es_test ${ELASTIC_VERSIONS:-7.17.28 8.19.26 9.5.7} ;;
        opensearch) family opensearch 2 os_start os_test ${OPENSEARCH_VERSIONS:-1.3.20 2.19.8 3.10.1} ;;
        *) echo "unknown family $fam" ;;
    esac
done; done
echo "results: $RES"
