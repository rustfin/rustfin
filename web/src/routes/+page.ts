// The start page. The sign-in page sends on whoever has no business there.
import { redirect } from "@sveltejs/kit";

export const load = () => redirect(307, "/sign-in");
