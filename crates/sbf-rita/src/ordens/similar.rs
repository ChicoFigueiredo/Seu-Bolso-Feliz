//! Nome aproximado: "digital ocean", "DigitalOcean" e "digitalocen" são o mesmo compromisso.
//! Só serve para a Rita achar candidatos; quem decide entre vários é o usuário (pergunta).

use sbf_regras::definicao::normalizar;

fn distancia(a: &[char], b: &[char]) -> usize {
    let mut anterior: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut atual = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let custo = usize::from(ca != cb);
            atual.push(
                (anterior[j] + custo)
                    .min(anterior[j + 1] + 1)
                    .min(atual[j] + 1),
            );
        }
        anterior = atual;
    }
    anterior[b.len()]
}

fn parecidos(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.len() >= 3 && (b.starts_with(a) || a.starts_with(b)) && a.len().min(b.len()) >= 3 {
        return true;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let limite = match ca.len().min(cb.len()) {
        0..=3 => 0,
        4..=6 => 1,
        _ => 2,
    };
    limite > 0 && distancia(&ca, &cb) <= limite
}

/// De 0 a 100.
#[must_use]
pub(crate) fn similaridade(a: &str, b: &str) -> u8 {
    let (na, nb) = (normalizar(a), normalizar(b));
    if na.is_empty() || nb.is_empty() {
        return 0;
    }
    if na == nb {
        return 100;
    }
    let (sa, sb) = (na.replace(' ', ""), nb.replace(' ', ""));
    if sa == sb {
        return 95;
    }
    if format!(" {na} ").contains(&format!(" {nb} "))
        || format!(" {nb} ").contains(&format!(" {na} "))
    {
        return 90;
    }
    let (ca, cb): (Vec<char>, Vec<char>) = (sa.chars().collect(), sb.chars().collect());
    if ca.len().min(cb.len()) >= 5 && distancia(&ca, &cb) <= (ca.len().max(cb.len()) / 7).max(1) {
        return 80;
    }
    let (ta, tb): (Vec<&str>, Vec<&str>) = (na.split(' ').collect(), nb.split(' ').collect());
    let (menor, maior) = if ta.len() <= tb.len() {
        (&ta, &tb)
    } else {
        (&tb, &ta)
    };
    let acertos = menor
        .iter()
        .filter(|t| maior.iter().any(|u| parecidos(t, u)))
        .count();
    if acertos == 0 {
        return 0;
    }
    let razao = acertos * 85 / maior.len().max(1);
    u8::try_from(razao.min(85)).unwrap_or(85)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn igual_junto_e_digitacao() {
        assert_eq!(similaridade("DigitalOcean", "digitalocean"), 100);
        assert_eq!(similaridade("Digital Ocean", "DigitalOcean"), 95);
        assert!(similaridade("digitalocen", "DigitalOcean") >= 80);
        assert!(similaridade("Diarista Josi", "diarista") >= 90);
        assert!(similaridade("Água", "agua") == 100);
    }

    #[test]
    fn outro_nome_fica_baixo() {
        assert!(similaridade("Encanador", "DigitalOcean") < 40);
        assert!(similaridade("Luz", "Aluguel") < 40);
    }

    #[test]
    fn centro_parecido() {
        assert!(similaridade("lg", "LG") == 100);
        assert!(similaridade("Foo", "Fox") < 80);
    }
}
