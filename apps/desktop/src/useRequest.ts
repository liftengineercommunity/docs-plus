import { useEffect, useState } from "react";

type CompletedRequest<T> =
  | { status: "success"; data: T }
  | { status: "error"; message: string };

export type RequestState<T> =
  | { status: "idle" }
  | { status: "loading" }
  | CompletedRequest<T>;

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function useRequest<Input, Output>(
  input: Input | null,
  load: (input: Input) => Promise<Output>,
): RequestState<Output> {
  const [completed, setCompleted] = useState<{
    input: Input;
    response: CompletedRequest<Output>;
  }>();

  useEffect(() => {
    if (input === null) return;

    // 別の入力に切り替わった後は、前のリクエストの結果を使わない。
    let current = true;
    load(input).then(
      (data) => {
        if (current) setCompleted({ input, response: { status: "success", data } });
      },
      (error: unknown) => {
        if (current) {
          setCompleted({ input, response: { status: "error", message: errorMessage(error) } });
        }
      },
    );

    return () => { current = false; };
  }, [input, load]);

  if (input === null) return { status: "idle" };
  if (completed?.input === input) return completed.response;
  return { status: "loading" };
}
