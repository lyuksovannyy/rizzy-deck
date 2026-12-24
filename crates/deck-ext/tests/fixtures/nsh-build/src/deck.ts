import { host } from "nsh";

/** Calls the host API. `nsh build` does not know `deck/ui`, whose `Deck` does the same. */
export async function call(method: string, params?: unknown): Promise<any> {
  const answer = await host.call("deck", { v: 1, method, params });
  if (answer.error) throw new Error(answer.error.message);
  return answer.result;
}
