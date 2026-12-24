import * as rt from "nsh:rt";
import { append, clone, component, element, insert, setup, template } from "nsh:rt";
import { host, mount, signal } from "nsh";
import { Button } from "nsh/base";

//#region \0nsh-app
(0, rt.target)?.("0.11.0");
setup(null, null, null, null, "{\"id\":\"com.example.built\",\"name\":\"Built\",\"version\":null,\"build\":null,\"development\":true}");

//#endregion
//#region deck.ts
/** Calls the host API. `nsh build` does not know `deck/ui`, whose `Deck` does the same. */
async function call(method, params) {
	const answer = await host.call("deck", {
		v: 1,
		method,
		params
	});
	if (answer.error) throw new Error(answer.error.message);
	return answer.result;
}

//#endregion
//#region App.tsx
const __nsh_ht0 = template([
	"text",
	null,
	"Ask"
]);
const version = signal("");
mount(() => (() => {
	const __nsh_hv0 = element("view");
	const __nsh_hv1 = element("text");
	insert(__nsh_hv1, () => `page ${host.params.surface.id}`);
	const __nsh_hv2 = element("text");
	insert(__nsh_hv2, () => `version ${version()}`);
	append(__nsh_hv0, __nsh_hv1);
	append(__nsh_hv0, __nsh_hv2);
	insert(__nsh_hv0, component(Button, {
		onPress: async () => version.set((await call("host.info")).extension.version),
		get children() {
			return clone(__nsh_ht0);
		}
	}), __nsh_hv2);
	return __nsh_hv0;
})());

//#endregion