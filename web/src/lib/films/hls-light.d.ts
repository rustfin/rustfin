// hls.js comes without types for its smaller build. They are the same.
declare module "hls.js/light" {
  export * from "hls.js";
  export { default } from "hls.js";
}
