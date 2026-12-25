// `out/bundle.js` is what `nsh build` (nsh 0.11.0) makes of this folder. After a change, run
// `nsh build . -o out` here and keep only `bundle.js` of what it writes.
import { host, mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { call } from "./deck";

const version = signal("");

mount(() => (
  <View>
    <Text>{`page ${host.params.surface.id}`}</Text>
    <Button onPress={async () => version.set((await call("host.info")).extension.version)}>
      <Text>Ask</Text>
    </Button>
    <Text>{`version ${version()}`}</Text>
  </View>
));
