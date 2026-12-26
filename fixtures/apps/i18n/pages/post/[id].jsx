import { useRouter } from "next/router";
import Link from "next/link";
const Show = (props) => {
  const { locale, locales, defaultLocale, domainLocales, isLocaleDomain, asPath, pathname, query } = useRouter();
  return <main><pre>{JSON.stringify({ locale, locales, defaultLocale, domainLocales, isLocaleDomain, asPath, pathname, query, props })}</pre><Link href="/about">about</Link><Link href="/about" locale="fr">fr</Link></main>;
};
export default Show;
const of = ({ locale = null, locales = null, defaultLocale = null, params = null }) => ({ locale, locales, defaultLocale, params });
export const getStaticPaths = ({ locales }) => ({ paths: locales?.length ? [...locales.map((locale) => ({ params: { id: 'one' }, locale })), { params: { id: 'deux é' }, locale: 'fr' }, '/post/plain', '/fr/post/texte'] : ['/post/one', '/post/plain'], fallback: 'blocking' });
export const getStaticProps = (context) => (context.params.id === 'none' ? { notFound: true } : { props: of(context), revalidate: 1000 });
