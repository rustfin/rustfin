// Signing in. The answer is made up until the server has accounts: only this function changes then.

/** True when signed in, false when the server refuses. Throws when there is no usable answer. */
export async function signIn(name: string, password: string): Promise<boolean> {
  void [name, password];
  return false;
}
