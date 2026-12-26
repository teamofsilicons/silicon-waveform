"use client";

/**
 * A page crashed while rendering: say so plainly, keep the digest for a report, and offer to try again. Both actions
 * are Silicon UI's ButtonLink, because its Button brings the motion library and this boundary is part of every page's
 * script, the public pages included.
 */
import { useEffect, type ComponentProps } from "react";
import { RotateCcw } from "lucide-react";
import { ButtonLink } from "@teamofsilicons/silicon-ui/button-link";
import { Problem } from "@/components/foundation/feedback/problem";

/** ButtonLink's look on a real button: "Try again" acts on this page, it leads nowhere. */
function PlainButton({ className, children, onClick }: ComponentProps<"a">) {
  return <button type="button" data-sq="surface" className={className} onClick={event => onClick?.(event as never)}>{children}</button>;
}

export default function ErrorPage({ error, reset }: { error: Error & { digest?: string }; reset: () => void }) {
  useEffect(() => {
    console.error(error);
  }, [error]);
  return (
    <main id="main">
      <Problem
        icon={<RotateCcw strokeWidth={1.5} />}
        title="This page stopped working"
        reference={error.digest}
        actions={
          <>
            <ButtonLink href="" as={PlainButton} variant="secondary" onClick={reset}>Try again</ButtonLink>
            <ButtonLink href="/" variant="ghost" data-sq="surface">Go to the home page</ButtonLink>
          </>
        }
      >
        <p>Something in the page failed{error.digest ? "" : `: ${error.message || "an unexpected error"}`}. Try again; if it keeps happening, quote the reference below when you report it.</p>
      </Problem>
    </main>
  );
}
