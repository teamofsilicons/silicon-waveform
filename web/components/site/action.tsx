/**
 * A plain link that looks like a button, for the public pages (server-rendered, no client router): Silicon UI's
 * ButtonLink, the same variants and sizes as its Button, with this site's squircle.
 *
 *   <Action href="/docs">Read the docs</Action>
 *   <Action href="/docs/apps/start/publish" variant="secondary">Publish an app</Action>
 */
import { ButtonLink, type ButtonLinkProps } from "@teamofsilicons/silicon-ui/button-link";

export interface ActionProps extends Omit<ButtonLinkProps, "as" | "variant" | "size"> {
  variant?: "primary" | "secondary" | "ghost";
  size?: "sm" | "md" | "lg";
}

export function Action(props: ActionProps) {
  return <ButtonLink {...props} data-sq="surface" />;
}
