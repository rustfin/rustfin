// What the app keeps with a place in the browser's history.
declare namespace App {
  interface PageState {
    /** The wall is one step back from this film or series. */
    isFromWall?: boolean;
    /** The address that the tile there leads to, when that isn't the one of this page any more. */
    tile?: string;
  }
}
