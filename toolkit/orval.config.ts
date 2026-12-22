// Settings for orval, which writes src/generated/ from the description of /v1.
import { defineConfig } from "orval";

export default defineConfig({
  rustfin: {
    input: "../api/openapi.json",
    output: {
      client: "fetch",
      mode: "split",
      target: "src/generated/api.ts",
      schemas: "src/generated/models",
      clean: true,
      // Off by default, and then an ID such as "a/b" changes the path.
      urlEncodeParameters: true,
      override: {
        title: () => "Operations",
        fetch: {
          runtimeImplementationStyle: "shared",
          // One client per server, so that an app can talk to several.
          httpClientInjection: "factory",
        },
      },
    },
  },
});
