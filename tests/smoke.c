/* Links the static library into a C program, the way a host will, and makes
 * one call of each kind. Exits 0 on success. Build and run it with
 * tests/smoke.sh, which builds the library with the Table API. */

#include <stdio.h>
#include <string.h>

#include "starlark_c.h"

static int failures = 0;

static void expect(int ok, const char *what, const char *json) {
    if (!ok) {
        fprintf(stderr, "FAIL: %s\n  %s\n", what, json);
        failures++;
    }
}

int main(void) {
    printf("%s\n", slc_version());
    expect(strstr(slc_version(), "+table") != NULL, "built with the Table API", slc_version());

    /* The general path: plain JSON in, plain JSON out. */
    const char *general = "def main(x, rate: float):\n    return {\"total\": x[\"a\"] * rate, \"tags\": (\"p\", \"q\")}\n";
    char *checked = slc_check(general);
    expect(strstr(checked, "\"ok\":true") != NULL, "check", checked);
    expect(strstr(checked, "\"name\":\"rate\"") != NULL, "check finds main's params", checked);
    slc_free_string(checked);

    char *value = slc_eval(general, "{\"inputs\": {\"x\": {\"a\": 2}, \"rate\": 3}}");
    expect(strstr(value, "\"value\":{\"total\":6.0,\"tags\":[\"p\",\"q\"]}") != NULL, "eval", value);
    slc_free_string(value);

    /* The Table API: plans, and a map_rows callback. */
    const char *code =
        "def main(orders: Table, min_amount: float) -> dict:\n"
        "    def tag(row):\n"
        "        return {\"id\": row[\"id\"], \"big\": row[\"amount\"] >= min_amount}\n"
        "    big = orders.filter(col(\"amount\").ge(min_amount))\n"
        "    return {\"big\": big, \"tagged\": orders.map_rows(tag)}\n";
    SlcRun *run = slc_run(code, "{\"tables\": [\"orders\"], \"inputs\": {\"min_amount\": 100}}");
    const char *result = slc_result(run);
    expect(strstr(result, "\"ok\":true") != NULL, "run", result);
    expect(strstr(result, "\"tables\":[\"/big\",\"/tagged\"]") != NULL, "run lists the tables", result);
    expect(strstr(result, "\"functions\":1") != NULL, "run registers map_rows", result);

    char *row = slc_call(run, 0, "{\"id\": {\"int\": \"1\"}, \"amount\": {\"float\": 150.0}}");
    expect(strstr(row, "\"big\":{\"bool\":true}") != NULL, "map_rows callback", row);
    slc_free_string(row);
    slc_free(run);

    char *bad = slc_eval("def main(:\n", "{}");
    expect(strstr(bad, "\"kind\":\"parse\"") != NULL, "parse error", bad);
    slc_free_string(bad);

    if (failures == 0) {
        printf("smoke test passed\n");
    }
    return failures == 0 ? 0 : 1;
}
