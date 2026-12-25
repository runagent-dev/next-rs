export const dynamicParams = false;
export const generateStaticParams = () => Array.from({ length: 20 }, (_, i) => ({ step: String(i) }));

export default async function Guide({ params }) {
  const { step } = await params;
  return <article>{Array.from({ length: 50 }, (_, i) => <p key={i}>Step {step}, line {i}</p>)}</article>;
}
