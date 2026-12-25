import { Icon } from "../ui/Icon.tsx";

/** The box and the pixel wordmark at the top of the side column. */
export function SideBrand() {
  return (
    <div className="side-brand">
      <Icon name="logo" />
      <span>
        We<span className="side-brand__mail">Mail</span>
        <span className="side-brand__it">It</span>
      </span>
    </div>
  );
}
