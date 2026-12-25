import { useCompose } from "../compose/composeApi.ts";
import { Icon } from "../ui/Icon.tsx";
import { InertButton } from "../ui/Inert.tsx";

/** New Message: in the side column, or in the top bar when the window has two panes. */
export function NewMessageButton() {
  const compose = useCompose();
  const words = (
    <>
      <Icon name="pen" />
      New Message
    </>
  );
  return compose.available ? (
    <button type="button" className="btn btn-primary new-msg" onClick={compose.openNew}>
      {words}
    </button>
  ) : (
    <InertButton label="New Message" className="btn btn-primary new-msg">
      {words}
    </InertButton>
  );
}
