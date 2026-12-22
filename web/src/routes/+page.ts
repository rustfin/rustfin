// The start page. There is only sign-in to send people to yet.
import { redirect } from "@sveltejs/kit";

export const load = () => redirect(307, "/sign-in");
