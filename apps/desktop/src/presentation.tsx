export function Notice({ error }: { error: string }) {
  return <p role="alert" className="notice">{error}</p>;
}
