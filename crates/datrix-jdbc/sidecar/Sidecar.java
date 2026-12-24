// Datrix JDBC sidecar. Line protocol over stdin/stdout, TAB-separated, fields escaped with
// backslash, \t, \n, \r and \N for SQL NULL. Run with: java Sidecar.java
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.sql.*;
import java.util.*;

public class Sidecar {
    static Connection conn;
    static PrintStream out;
    // CANCEL arrives on the reader thread while a command runs on the worker thread.
    static volatile Statement current;
    static volatile boolean cancelled;

    static String esc(String s) {
        if (s == null) return "\\N";
        StringBuilder b = new StringBuilder(s.length());
        for (char c : s.toCharArray()) {
            switch (c) {
                case '\\': b.append("\\\\"); break;
                case '\t': b.append("\\t"); break;
                case '\n': b.append("\\n"); break;
                case '\r': b.append("\\r"); break;
                default: b.append(c);
            }
        }
        return b.toString();
    }

    static String unesc(String s) {
        if (s.indexOf('\\') < 0) return s;
        StringBuilder b = new StringBuilder();
        for (int i = 0; i < s.length(); i++) {
            char c = s.charAt(i);
            if (c == '\\' && i + 1 < s.length()) {
                char n = s.charAt(++i);
                b.append(n == 't' ? '\t' : n == 'n' ? '\n' : n == 'r' ? '\r' : n);
            } else b.append(c);
        }
        return b.toString();
    }

    static long lastFlush = System.nanoTime();

    static synchronized void write(String... f) {
        StringBuilder b = new StringBuilder();
        for (int i = 0; i < f.length; i++) { if (i > 0) b.append('\t'); b.append(esc(f[i])); }
        out.print(b.append('\n'));
    }

    /** A reply the host waits for: written and flushed at once. */
    static synchronized void send(String... f) {
        write(f);
        out.flush();
        lastFlush = System.nanoTime();
    }

    /** A result row: buffered, flushed when the buffer fills, every 100 ms, and by the END/reply that follows. */
    static synchronized void sendRow(String... f) {
        write(f);
        long now = System.nanoTime();
        if (now - lastFlush > 100_000_000L) { out.flush(); lastFlush = now; }
    }

    static void connect(String[] a) throws Exception {
        // CONNECT url user password driverClass jars(;-separated)
        List<URL> urls = new ArrayList<>();
        for (String j : a[5].split(";")) if (!j.isEmpty()) urls.add(new File(j).toURI().toURL());
        URLClassLoader cl = new URLClassLoader(urls.toArray(new URL[0]), Sidecar.class.getClassLoader());
        Driver d = (Driver) Class.forName(a[4], true, cl).getDeclaredConstructor().newInstance();
        Properties p = new Properties();
        if (!a[2].isEmpty()) p.setProperty("user", a[2]);
        if (!a[3].isEmpty()) p.setProperty("password", a[3]);
        conn = d.connect(a[1], p);
        if (conn == null) throw new SQLException("driver rejected URL: " + a[1]);
        String product = conn.getMetaData().getDatabaseProductName();
        beginIsACall = product != null && (product.startsWith("Oracle") || product.startsWith("DB2"));
        send("OK");
    }

    /** Oracle and Db2 know no BEGIN: a transaction is what comes while auto-commit is off. */
    static boolean beginIsACall;

    /** Whether `sql` was BEGIN, or the COMMIT or ROLLBACK that ends it, and has been done. */
    static boolean transaction(String sql) throws SQLException {
        String word = sql.trim().toUpperCase(java.util.Locale.ROOT);
        if (!beginIsACall) return false;
        if (word.equals("BEGIN")) {
            conn.setAutoCommit(false);
            return true;
        }
        if (conn.getAutoCommit() || !(word.equals("COMMIT") || word.equals("ROLLBACK"))) return false;
        if (word.equals("COMMIT")) conn.commit(); else conn.rollback();
        conn.setAutoCommit(true);
        return true;
    }

    /** The error ended the connection. */
    static boolean lost(Throwable t) {
        if (conn == null) return false;
        for (int i = 0; t != null && i < 10; t = t.getCause(), i++) {
            String state = t instanceof SQLException ? ((SQLException) t).getSQLState() : null;
            // Connection exception: this one, or one the server has to another server.
            if (state != null && state.startsWith("08")) {
                try { return !conn.isValid(5); } catch (Throwable e) { return true; }
            }
        }
        try { return conn.isClosed(); } catch (Throwable e) { return false; }
    }

    static void exec(String[] a) throws Exception {
        // EXEC limit sql. Rows are sent as they are read; CANCEL ends the result early (END 1).
        int limit = Integer.parseInt(a[1]);
        if (transaction(a[2])) {
            send("AFFECTED", "0");
            return;
        }
        try (Statement st = conn.createStatement()) {
            current = st;
            try {
                st.setMaxRows(limit + 1);
                st.setFetchSize(Math.min(500, limit + 1)); // strict drivers (H2) reject a fetch size above max rows
                if (st.execute(a[2])) {
                    try (ResultSet rs = st.getResultSet()) {
                        ResultSetMetaData m = rs.getMetaData();
                        int n = m.getColumnCount();
                        String[] cols = new String[n + 1];
                        cols[0] = "RS";
                        for (int i = 1; i <= n; i++) cols[i] = m.getColumnLabel(i);
                        send(cols);
                        int count = 0;
                        boolean truncated = false;
                        while (rs.next()) {
                            if (count >= limit || cancelled) { truncated = true; break; }
                            String[] row = new String[n + 1];
                            row[0] = "R";
                            for (int i = 1; i <= n; i++) row[i] = rs.getString(i);
                            sendRow(row);
                            count++;
                        }
                        send("END", truncated ? "1" : "0");
                    }
                } else {
                    send("AFFECTED", Long.toString(st.getLargeUpdateCount()));
                }
            } catch (SQLException e) {
                if (!cancelled) throw e;
                send("END", "1"); // the driver aborted the statement because we asked it to
            } finally {
                current = null;
            }
        }
    }

    /** Schemas that belong to the server, not the user (PostgreSQL, SQL Server, Oracle, Db2, ClickHouse, H2...). */
    static final Set<String> SYSTEM = new HashSet<>(java.util.Arrays.asList(
            "information_schema", "sys", "system", "guest",
            // Oracle
            "sysman", "outln", "dbsnmp", "xdb", "ctxsys", "mdsys", "ordsys", "ordplugins", "olapsys", "wmsys", "exfsys", "appqossys",
            "audsys", "gsmadmin_internal", "lbacsys", "dvsys", "dvf", "ojvmsys", "remote_scheduler_agent", "dip", "anonymous", "xs$null",
            "oracle_ocm", "ords_metadata", "ords_public_user", "gsmcatuser", "gsmuser", "gsmrootuser", "sys$umf", "sysbackup", "sysdg", "syskm", "sysrac",
            // Db2
            "sysibm", "syscat", "sysstat", "systools", "sysfun", "sysproc", "sysibmadm", "sysibminternal", "sysibmts", "syspublic", "nullid", "sqlj", "syscat_ext",
            // SQL Server fixed database roles (exact names: a prefix rule would hide a user schema called db_app)
            "db_owner", "db_accessadmin", "db_securityadmin", "db_ddladmin", "db_backupoperator", "db_datareader", "db_datawriter", "db_denydatareader", "db_denydatawriter"));

    static boolean system(String s) {
        if (s == null) return false; // MySQL-style drivers have no schemas, and their tables are not system ones
        String l = s.toLowerCase();
        return SYSTEM.contains(l) || l.startsWith("pg_");
    }

    static String defaultSchema() {
        try { return conn.getSchema(); } catch (Throwable t) { return null; }
    }

    /** SCHEMAS: the default schema first (marked "1"), then the other user schemas. */
    static void schemas() throws Exception {
        String def = defaultSchema();
        try (ResultSet rs = conn.getMetaData().getSchemas()) {
            while (rs.next()) {
                String s = rs.getString("TABLE_SCHEM");
                send("R", s, s != null && s.equals(def) ? "1" : "0");
            }
        }
        send("END", "0");
    }

    /** TABLES: schema, name, view flag. System schemas are left out. */
    static void tables() throws Exception {
        DatabaseMetaData m = conn.getMetaData();
        try (ResultSet rs = m.getTables(null, null, "%", new String[]{"TABLE", "VIEW", "SYSTEM TABLE", "SYSTEM VIEW"})) {
            while (rs.next()) {
                String s = rs.getString("TABLE_SCHEM");
                send("R", s == null ? "" : s, rs.getString("TABLE_NAME"), String.valueOf(rs.getString("TABLE_TYPE")).endsWith("VIEW") ? "1" : "0");
            }
        }
        send("END", "0");
    }

    /** ROUTINES: schema, name, "1" for a procedure. Best effort, capped. */
    static void routines() throws Exception {
        int n = 0;
        try (ResultSet rs = conn.getMetaData().getProcedures(null, null, "%")) {
            while (rs.next() && n < 2000) {
                String s = rs.getString("PROCEDURE_SCHEM");
                if (system(s)) continue;
                String name = rs.getString("PROCEDURE_NAME");
                int semi = name.indexOf(';'); // SQL Server appends ";1"
                if (semi > 0) name = name.substring(0, semi);
                send("R", s == null ? "" : s, name, rs.getShort("PROCEDURE_TYPE") == DatabaseMetaData.procedureReturnsResult ? "0" : "1");
                n++;
            }
        }
        send("END", "0");
    }

    /** FKS: table schema, table, referenced schema, referenced table, columns and referenced columns (joined by ). */
    static void foreignKeys() throws Exception {
        DatabaseMetaData m = conn.getMetaData();
        List<String[]> tabs = new ArrayList<>();
        try (ResultSet rs = m.getTables(null, null, "%", new String[]{"TABLE"})) {
            while (rs.next() && tabs.size() < 1000) {
                String s = rs.getString("TABLE_SCHEM");
                if (!system(s)) tabs.add(new String[]{s, rs.getString("TABLE_NAME")});
            }
        }
        for (String[] t : tabs) {
            Map<String, String[]> fks = new LinkedHashMap<>();
            try (ResultSet rs = m.getImportedKeys(null, t[0], t[1])) {
                while (rs.next()) {
                    String ps = nz(rs.getString("PKTABLE_SCHEM")), pt = rs.getString("PKTABLE_NAME");
                    String key = rs.getString("FK_NAME") + "|" + ps + "|" + pt;
                    String[] f = fks.get(key);
                    if (f == null) { f = new String[]{ps, pt, "", ""}; fks.put(key, f); }
                    String sep = String.valueOf((char) 31); // joins the column names of one key
                    f[2] += (f[2].isEmpty() ? "" : sep) + rs.getString("FKCOLUMN_NAME");
                    f[3] += (f[3].isEmpty() ? "" : sep) + rs.getString("PKCOLUMN_NAME");
                }
            } catch (SQLException ignored) { continue; } // one unreadable table must not hide the rest
            for (String[] f : fks.values()) send("R", nz(t[0]), t[1], f[0], f[1], f[2], f[3]);
        }
        send("END", "0");
    }

    static String nz(String s) { return s == null ? "" : s; }

    /** The schema a table name without a prefix belongs to: the one named public (any case), else the default. */
    static String bareSchema(DatabaseMetaData m) {
        try (ResultSet rs = m.getSchemas()) {
            while (rs.next()) {
                String s = rs.getString("TABLE_SCHEM");
                if (s != null && s.equalsIgnoreCase("public")) return s;
            }
        } catch (SQLException ignored) { }
        return defaultSchema();
    }

    static void columns(String[] a) throws Exception {
        DatabaseMetaData m = conn.getMetaData();
        // COLUMNS: table, schema. The host drops "public", so without a schema it is a table of the schema called
        // public when there is one, else of the default schema.
        String table = a[1];
        String schema = a[2].isEmpty() ? bareSchema(m) : a[2];
        Set<String> pk = new HashSet<>();
        try (ResultSet rs = m.getPrimaryKeys(null, schema, table)) { while (rs.next()) pk.add(rs.getString("COLUMN_NAME")); }
        try (ResultSet rs = m.getColumns(null, schema, table, "%")) {
            while (rs.next()) {
                String name = rs.getString("COLUMN_NAME");
                send("R", name, rs.getString("TYPE_NAME"),
                        rs.getInt("NULLABLE") == DatabaseMetaData.columnNoNulls ? "0" : "1", pk.contains(name) ? "1" : "0");
            }
        }
        send("END", "0");
    }

    public static void main(String[] args) throws Exception {
        out = new PrintStream(new BufferedOutputStream(new FileOutputStream(FileDescriptor.out), 64 * 1024), false, "UTF-8");
        // A driver that prints to System.out would corrupt the protocol; its output goes to stderr instead.
        System.setOut(System.err);
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        java.util.concurrent.ExecutorService worker = java.util.concurrent.Executors.newSingleThreadExecutor();
        String line;
        while ((line = in.readLine()) != null) {
            final String[] a = line.split("\t", -1);
            for (int i = 0; i < a.length; i++) a[i] = unesc(a[i]);
            if (a[0].equals("CANCEL")) {
                cancelled = true;
                Statement st = current;
                if (st != null) try { st.cancel(); } catch (Throwable ignored) { }
                continue;
            }
            if (a[0].equals("QUIT")) {
                try { if (conn != null) conn.close(); } catch (Throwable ignored) { }
                System.exit(0);
            }
            cancelled = false; // reset here, in submit order, so a CANCEL right behind this command still sticks
            worker.submit(() -> {
                try {
                    switch (a[0]) {
                        case "CONNECT": connect(a); break;
                        case "EXEC": exec(a); break;
                        case "TABLES": tables(); break;
                        case "SCHEMAS": schemas(); break;
                        case "ROUTINES": routines(); break;
                        case "FKS": foreignKeys(); break;
                        case "COLUMNS": columns(a); break;
                        default: send("ERR", "unknown command " + a[0]);
                    }
                } catch (Throwable t) {
                    // Errors such as ExceptionInInitializerError carry no text: the cause chain says what really failed.
                    String m = t.getMessage() != null ? t.getMessage() : t.toString();
                    for (Throwable c = t.getCause(); c != null && c != c.getCause() && m.length() < 600; c = c.getCause()) {
                        String cause = c.getMessage() != null ? c.getMessage() : c.toString();
                        if (!m.contains(cause)) m += " <- " + cause; // drivers often wrap a cause and repeat its text
                    }
                    send(lost(t) ? "LOST" : "ERR", m);
                }
            });
        }
        System.exit(0);
    }
}
