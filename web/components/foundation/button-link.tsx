/**
 * A link that looks like a button: navigation goes through a link, never a button with a router push. Silicon UI's
 * ButtonLink (the same variants and sizes as its Button) on next/link, with this site's squircle.
 *
 *   <ButtonLink href={paths.signIn} size="lg">Sign in</ButtonLink>
 *   <ButtonLink href="https://apps.teamofsilicons.com" variant="secondary" external>Make an app</ButtonLink>
 */
import Link from "next/link";
import { ButtonLink as SiliconButtonLink, type ButtonLinkProps as SiliconButtonLinkProps } from "@teamofsilicons/silicon-ui/button-link";

export interface ButtonLinkProps extends Omit<SiliconButtonLinkProps, "as"> {
  /** A plain <a> for other sites (no client-side navigation, no prefetch). */
  external?: boolean;
}

export function ButtonLink({ external, ...props }: ButtonLinkProps) {
  return <SiliconButtonLink {...props} as={external ? undefined : Link} data-sq="surface" />;
}
