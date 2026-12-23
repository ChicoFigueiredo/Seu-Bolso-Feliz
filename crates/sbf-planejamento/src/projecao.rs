//! O motor de projeção: puro, sem banco (spec 11, "Motor de projeção").
//!
//! Dado um [`Recorrente`], as exceções e as conciliações dele, calcula as [`Ocorrencia`]s
//! de qualquer competência. Nada é gravado; reprojetar dá sempre os mesmos ids e totais.

use std::collections::HashMap;

use crate::banco::{Seguida, valor_seguido};
use crate::modelo::Calculado;
use crate::{
    CalculoDaOcorrencia, Certeza, Competencia, Conciliacao, Data, EstadoDaOcorrencia, Excecao,
    ExcecaoGravada, Frequencia, IdOcorrencia, Natureza, Ocorrencia, PagamentoInformado, Prazo,
    Recorrente, Versao,
};

/// A versão vigente numa competência: a de maior `desde` que ainda não passou dela.
pub fn versao_vigente(recorrente: &Recorrente, competencia: Competencia) -> Option<&Versao> {
    recorrente
        .versoes
        .iter()
        .filter(|v| v.desde <= competencia)
        .max_by_key(|v| v.desde)
}

/// A data da regra naquela competência, se a frequência gera ocorrência nela.
fn data_da_regra(frequencia: &Frequencia, c: Competencia) -> Option<Data> {
    match *frequencia {
        Frequencia::Mensal { dia } => Some(c.dia(dia)),
        Frequencia::CadaNMeses { n, dia, primeira } => {
            let passo = i32::from(n);
            let diferenca = primeira.meses_ate(c);
            (passo > 0 && diferenca >= 0 && diferenca % passo == 0).then(|| c.dia(dia))
        }
        Frequencia::Anual { mes, dia } => (c.mes == mes).then(|| c.dia(dia)),
        Frequencia::Unica { data } => (Competencia::de_data(data) == c).then_some(data),
    }
}

/// De quantos em quantos meses a frequência gera, para numerar as parcelas.
fn passo_em_meses(frequencia: &Frequencia) -> i32 {
    match *frequencia {
        Frequencia::CadaNMeses { n, .. } => i32::from(n.max(1)),
        Frequencia::Anual { .. } => 12,
        Frequencia::Mensal { .. } | Frequencia::Unica { .. } => 1,
    }
}

/// O que a projeção recebe de fora do recorrente: as rubricas que o desconto em folha segue
/// e o que o Cálculo do Modelo de compromisso deu para cada competência.
#[derive(Clone, Copy, Default)]
pub(crate) struct Apoio<'a> {
    pub seguidas: &'a [Seguida],
    pub calculados: Option<&'a HashMap<Competencia, Calculado>>,
    /// Os pagamentos informados vivos do recorrente (D6): o pago informado é a soma deles.
    pub pagamentos: &'a [PagamentoInformado],
}

/// As exceções e conciliações de um recorrente, indexadas por ocorrência.
struct Contexto<'a> {
    /// O início do acompanhamento: antes dele, sem pago informado, nada está em atraso.
    inicio: Option<Data>,
    excecoes: HashMap<&'a IdOcorrencia, Vec<&'a ExcecaoGravada>>,
    conciliacoes: HashMap<&'a IdOcorrencia, Vec<&'a Conciliacao>>,
    /// A soma dos pagamentos informados vivos de cada ocorrência.
    pagamentos: HashMap<&'a IdOcorrencia, crate::Centavos>,
    /// Desconto em folha que segue a rubrica: o valor que a composição vigente dá a ele.
    seguidas: &'a [Seguida],
    /// O previsto que o Cálculo do modelo deu a cada competência.
    calculados: Option<&'a HashMap<Competencia, Calculado>>,
}

impl<'a> Contexto<'a> {
    fn novo(
        recorrente: &Recorrente,
        excecoes: &'a [ExcecaoGravada],
        conciliacoes: &'a [Conciliacao],
        inicio: Option<Data>,
        apoio: Apoio<'a>,
    ) -> Contexto<'a> {
        let mut por_excecao: HashMap<&IdOcorrencia, Vec<&ExcecaoGravada>> = HashMap::new();
        for e in excecoes
            .iter()
            .filter(|e| !e.desfeita && e.ocorrencia.recorrente == recorrente.id)
        {
            por_excecao.entry(&e.ocorrencia).or_default().push(e);
        }
        let mut por_conciliacao: HashMap<&IdOcorrencia, Vec<&Conciliacao>> = HashMap::new();
        for c in conciliacoes
            .iter()
            .filter(|c| c.ocorrencia.recorrente == recorrente.id)
        {
            por_conciliacao.entry(&c.ocorrencia).or_default().push(c);
        }
        let mut pagamentos: HashMap<&IdOcorrencia, crate::Centavos> = HashMap::new();
        for p in apoio
            .pagamentos
            .iter()
            .filter(|p| !p.desfeito && p.ocorrencia.recorrente == recorrente.id)
        {
            *pagamentos.entry(&p.ocorrencia).or_default() += p.valor;
        }
        Contexto {
            inicio,
            excecoes: por_excecao,
            conciliacoes: por_conciliacao,
            pagamentos,
            seguidas: apoio.seguidas,
            calculados: apoio.calculados,
        }
    }
}

/// O que as exceções vigentes (a última de cada tipo vale) dizem de uma ocorrência.
#[derive(Default)]
struct Decisoes {
    adiar: Option<Option<Data>>,
    dispensada: bool,
    valor_so_deste_mes: Option<crate::Centavos>,
    centro_so_deste_mes: Option<String>,
}

fn decisoes(excecoes: &[&ExcecaoGravada]) -> Decisoes {
    let mut d = Decisoes::default();
    for e in excecoes {
        match &e.excecao {
            Excecao::Adiar { nova_data } => d.adiar = Some(*nova_data),
            Excecao::Dispensar { .. } => d.dispensada = true,
            Excecao::ValorSoDesteMes { valor } => d.valor_so_deste_mes = Some(*valor),
            // Legado do esquema 9: a migração 10 o converteu em pagamentos informados e a
            // exceção deixou de valer (ADR-012: uma implementação viva).
            Excecao::PagoInformado { .. } => {}
            // Quem a usa é o Cálculo (a quantidade vai ao script); aqui não muda o estado.
            Excecao::QuantidadeSoDesteMes { .. } => {}
            Excecao::CentroSoDesteMes { centro } => d.centro_so_deste_mes = Some(centro.clone()),
        }
    }
    d
}

/// Projeta as ocorrências de `de` a `ate` (inclusive), com as suprimidas marcadas pelos
/// estados `SuprimidaPor*`. Quem monta o controle filtra o que não deve aparecer.
/// Sem início do acompanhamento: veja [`projetar_desde`].
pub fn projetar(
    recorrente: &Recorrente,
    excecoes: &[ExcecaoGravada],
    conciliacoes: &[Conciliacao],
    de: Competencia,
    ate: Competencia,
    hoje: Data,
) -> Vec<Ocorrencia> {
    projetar_desde(recorrente, excecoes, conciliacoes, de, ate, hoje, None)
}

/// Como [`projetar`], com o início do acompanhamento: uma ocorrência de vencimento
/// original anterior a essa data, sem pagamento informado, nunca fica `EmAtraso` (pago vazio é "não
/// informado", não "não pago"), salvo se tiver `Excecao::Adiar`, que diz que ainda é devida.
pub fn projetar_desde(
    recorrente: &Recorrente,
    excecoes: &[ExcecaoGravada],
    conciliacoes: &[Conciliacao],
    de: Competencia,
    ate: Competencia,
    hoje: Data,
    inicio: Option<Data>,
) -> Vec<Ocorrencia> {
    let total = de.meses_ate(ate);
    projetar_competencias_desde(
        recorrente,
        excecoes,
        conciliacoes,
        (0..=total).map(|i| de.somar_meses(i)),
        hoje,
        inicio,
    )
}

/// Projeta só as competências dadas (a ordem da saída é a da entrada).
pub fn projetar_competencias(
    recorrente: &Recorrente,
    excecoes: &[ExcecaoGravada],
    conciliacoes: &[Conciliacao],
    competencias: impl IntoIterator<Item = Competencia>,
    hoje: Data,
) -> Vec<Ocorrencia> {
    projetar_competencias_desde(recorrente, excecoes, conciliacoes, competencias, hoje, None)
}

/// [`projetar_competencias`] com o início do acompanhamento.
pub fn projetar_competencias_desde(
    recorrente: &Recorrente,
    excecoes: &[ExcecaoGravada],
    conciliacoes: &[Conciliacao],
    competencias: impl IntoIterator<Item = Competencia>,
    hoje: Data,
    inicio: Option<Data>,
) -> Vec<Ocorrencia> {
    projetar_competencias_seguindo(
        recorrente,
        excecoes,
        conciliacoes,
        competencias,
        hoje,
        inicio,
        Apoio::default(),
    )
}

/// [`projetar_competencias_desde`] com as rubricas que o desconto em folha segue (spec 12,
/// D4): o previsto de um compromisso de desconto em folha vem da rubrica ligada na
/// composição vigente do Salário; sem composição que o cite, vale o último valor (a versão).
pub(crate) fn projetar_competencias_seguindo(
    recorrente: &Recorrente,
    excecoes: &[ExcecaoGravada],
    conciliacoes: &[Conciliacao],
    competencias: impl IntoIterator<Item = Competencia>,
    hoje: Data,
    inicio: Option<Data>,
    apoio: Apoio<'_>,
) -> Vec<Ocorrencia> {
    let contexto = Contexto::novo(recorrente, excecoes, conciliacoes, inicio, apoio);
    competencias
        .into_iter()
        .filter_map(|c| ocorrencia_em(recorrente, &contexto, c, hoje))
        .collect()
}

/// A numeração da parcela e o `total`, se o prazo é de parcelas e a competência cabe nele.
/// `Err(())` quando o prazo não deixa gerar nesta competência.
fn numerar(
    prazo: &Prazo,
    frequencia: &Frequencia,
    c: Competencia,
) -> Result<Option<(u32, u32)>, ()> {
    match *prazo {
        Prazo::SemFim | Prazo::Desconhecido => Ok(None),
        Prazo::AteCompetencia(limite) => {
            if c < limite {
                Ok(None)
            } else {
                Err(())
            }
        }
        Prazo::Parcelas { total, primeira } => {
            let diferenca = primeira.meses_ate(c);
            if diferenca < 0 {
                return Err(());
            }
            let numero = u32::try_from(diferenca / passo_em_meses(frequencia)).map_err(|_| ())? + 1;
            if numero > total {
                return Err(());
            }
            Ok(Some((numero, total)))
        }
    }
}

fn ocorrencia_em(
    rec: &Recorrente,
    contexto: &Contexto<'_>,
    c: Competencia,
    hoje: Data,
) -> Option<Ocorrencia> {
    let versao = versao_vigente(rec, c)?;
    let vencimento_original = data_da_regra(&versao.frequencia, c)?;
    let parcela = numerar(&rec.prazo, &versao.frequencia, c).ok()?;
    let id = IdOcorrencia {
        recorrente: rec.id.clone(),
        competencia: c,
        parcela: parcela.map(|(n, _)| n),
    };

    let excecoes = contexto.excecoes.get(&id).map_or(&[][..], Vec::as_slice);
    let decisoes = decisoes(excecoes);
    let conciliacoes = contexto
        .conciliacoes
        .get(&id)
        .map_or(&[][..], Vec::as_slice);

    let sugestao_de_conciliacao = conciliacoes.iter().any(|x| !x.confirmada);
    let confirmadas: Vec<&&Conciliacao> = conciliacoes.iter().filter(|x| x.confirmada).collect();
    let conciliado = (!confirmadas.is_empty()).then(|| confirmadas.iter().map(|x| x.valor).sum());

    let seguido = matches!(rec.natureza, Natureza::DescontoEmFolha)
        .then(|| valor_seguido(contexto.seguidas, c))
        .flatten();
    let calculado = contexto.calculados.and_then(|m| m.get(&c));
    let previsto = decisoes
        .valor_so_deste_mes
        .or(calculado.and_then(|k| k.valor))
        .or(seguido)
        .or(versao.valor);
    let vencimento = match decisoes.adiar {
        Some(Some(nova)) => nova,
        _ => vencimento_original,
    };

    let motivo_da_supressao = supressao(rec, c);
    let pago_informado = contexto.pagamentos.get(&id).copied();
    let tem_pago = pago_informado.is_some() || conciliado.is_some();
    let estado = if let (Some(s), false) = (motivo_da_supressao, tem_pago) {
        s
    } else {
        let antes_do_inicio = contexto.inicio.is_some_and(|i| vencimento_original < i);
        // Antes do início, só o adiar diz que ainda é devida.
        let pode_atrasar = !antes_do_inicio || decisoes.adiar.is_some();
        estado_da(
            &decisoes,
            previsto,
            pago_informado,
            conciliado,
            vencimento,
            hoje,
            pode_atrasar,
        )
    };

    Some(Ocorrencia {
        id,
        nome: rec.nome.clone(),
        grupo: rec.grupo.clone(),
        subgrupo: rec.subgrupo.clone(),
        posicao: rec.posicao,
        natureza: rec.natureza,
        vencimento,
        vencimento_original,
        previsto,
        certeza: versao.certeza,
        fonte: versao.fonte,
        pago_informado,
        conciliado,
        estado,
        parcela,
        conta: versao.conta.clone(),
        centro: decisoes
            .centro_so_deste_mes
            .clone()
            .or_else(|| versao.centro.clone()),
        fornecedor: versao.fornecedor.clone(),
        versao: versao.id.clone(),
        calculo: calculado.map(|k| CalculoDaOcorrencia {
            modelo: k.modelo.clone(),
            explicacao: k.explicacao.clone(),
            quantidade: k.quantidade,
            ajustada: k.ajustada,
            aviso: k.aviso.clone(),
        }),
        prazo_desconhecido: matches!(rec.prazo, Prazo::Desconhecido),
        sugestao_de_conciliacao,
    })
}

/// Pausa e cancelamento suprimem; o cancelamento tem a palavra final.
fn supressao(rec: &Recorrente, c: Competencia) -> Option<EstadoDaOcorrencia> {
    if rec.cancelamento.as_ref().is_some_and(|x| c >= x.desde) {
        return Some(EstadoDaOcorrencia::SuprimidaPorCancelamento);
    }
    rec.pausas
        .iter()
        .any(|p| p.desde <= c && p.ate.is_none_or(|ate| c < ate))
        .then_some(EstadoDaOcorrencia::SuprimidaPorPausa)
}

/// O maior entre o pago informado e o conciliado (D7), quando há algum.
fn maior_pago(
    informado: Option<crate::Centavos>,
    conciliado: Option<crate::Centavos>,
) -> Option<crate::Centavos> {
    match (informado, conciliado) {
        (Some(i), Some(c)) => Some(i.max(c)),
        (i, c) => i.or(c),
    }
}

fn estado_da(
    d: &Decisoes,
    previsto: Option<crate::Centavos>,
    pago_informado: Option<crate::Centavos>,
    conciliado: Option<crate::Centavos>,
    vencimento: Data,
    hoje: Data,
    pode_atrasar: bool,
) -> EstadoDaOcorrencia {
    // O que conta como pago é o maior entre o informado e o conciliado (D7): o informado não
    // se soma ao conciliado, nem o desconta duas vezes.
    if let Some(p) = maior_pago(pago_informado, conciliado) {
        if previsto.is_some_and(|previsto| p < previsto) {
            return EstadoDaOcorrencia::Parcial;
        }
        // Conciliada só quando o banco cobre o previsto; do contrário, o que passa do
        // conciliado ainda está a conferir.
        let banco_cobre = conciliado.is_some_and(|c| previsto.is_none_or(|previsto| c >= previsto));
        return if banco_cobre {
            EstadoDaOcorrencia::Conciliada
        } else {
            EstadoDaOcorrencia::PagoInformado
        };
    }
    if d.dispensada {
        return EstadoDaOcorrencia::Dispensada;
    }
    if pode_atrasar && vencimento < hoje {
        return EstadoDaOcorrencia::EmAtraso;
    }
    if d.adiar.is_some() {
        return EstadoDaOcorrencia::Adiada;
    }
    EstadoDaOcorrencia::Prevista
}

/// Atalhos de leitura que o serviço e os testes usam.
impl Ocorrencia {
    /// O pago que conta (D7): o maior entre o pago informado e o conciliado. O informado não
    /// se soma ao conciliado.
    pub fn pago(&self) -> Option<crate::Centavos> {
        maior_pago(self.pago_informado, self.conciliado)
    }

    /// Venceu antes do início do acompanhamento e não foi adiada (spec 19 §3.5): sai de
    /// atraso, de "falta pagar", do livre e dos vigias. Continua consultável no ciclo dela.
    pub fn cortada(&self, inicio: Option<crate::Data>) -> bool {
        inicio.is_some_and(|i| self.vencimento < i)
            && self.vencimento == self.vencimento_original
            && !matches!(
                self.estado,
                EstadoDaOcorrencia::EmAtraso | EstadoDaOcorrencia::Adiada
            )
    }

    pub fn suprimida(&self) -> bool {
        matches!(
            self.estado,
            EstadoDaOcorrencia::SuprimidaPorPausa | EstadoDaOcorrencia::SuprimidaPorCancelamento
        )
    }

    /// Quanto ainda falta pagar (D7): `max(0, previsto − max(informado, conciliado))`. É 0
    /// quando dispensada ou suprimida; o previsto inteiro quando nada foi pago; `None` sem
    /// valor previsto e sem pago. Nunca negativo: pagar a mais deixa a falta em 0.
    pub fn falta(&self) -> Option<crate::Centavos> {
        use crate::Centavos;
        if self.suprimida() || self.estado == EstadoDaOcorrencia::Dispensada {
            return Some(Centavos(0));
        }
        match (self.previsto, self.pago()) {
            (Some(previsto), Some(pago)) => Some(Centavos((previsto.0 - pago.0).max(0))),
            (Some(previsto), None) => Some(previsto),
            (None, Some(_)) => Some(Centavos(0)),
            (None, None) => None,
        }
    }

    /// Quanto do pago informado ainda espera o banco (D7, "informados, a conferir"):
    /// `max(0, min(previsto, informado) − conciliado)`. Sem previsto, vale o informado. Zero
    /// sem pago informado, ou quando o conciliado já o cobre: o mesmo dinheiro não conta duas
    /// vezes.
    pub fn a_conferir(&self) -> crate::Centavos {
        let Some(informado) = self.pago_informado else {
            return crate::Centavos(0);
        };
        let ate = self
            .previsto
            .map_or(informado, |previsto| previsto.min(informado));
        let conciliado = self.conciliado.unwrap_or_default();
        crate::Centavos((ate.0 - conciliado.0).max(0))
    }

    /// Falta pagar e já passou do vencimento (em atraso, ou parcial vencida).
    pub fn devida_vencida(&self, hoje: Data) -> bool {
        match self.estado {
            EstadoDaOcorrencia::EmAtraso => true,
            EstadoDaOcorrencia::Parcial => self.vencimento < hoje,
            _ => false,
        }
    }

    /// Valor estimado ou desconhecido: o número que sai dele é estimativa.
    pub fn e_incerta(&self) -> bool {
        self.previsto.is_none() || self.certeza == Certeza::Estimado
    }

    pub fn e_entrada(&self) -> bool {
        matches!(self.natureza, Natureza::Entrada)
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use crate::{Autor, Cancelamento, Centavos, Fonte, Pausa};

    const HOJE: Data = Data {
        ano: 2026,
        mes: 11,
        dia: 16,
    };

    fn comp(ano: i32, mes: u8) -> Competencia {
        Competencia { ano, mes }
    }

    fn versao(desde: Competencia, valor: i64, frequencia: Frequencia) -> Versao {
        Versao {
            id: format!("v{desde}"),
            desde,
            valor: Some(Centavos(valor)),
            certeza: Certeza::Confirmado,
            fonte: Fonte::Usuario,
            frequencia,
            conta: None,
            centro: None,
            fornecedor: None,
            categoria: None,
            nota: None,
        }
    }

    fn regra(prazo: Prazo, versoes: Vec<Versao>) -> Recorrente {
        Recorrente {
            id: "rec".into(),
            nome: "Streaming Exemplo".into(),
            grupo: "Assinaturas".into(),
            subgrupo: None,
            posicao: 1,
            natureza: Natureza::Saida,
            prazo,
            versoes,
            pausas: vec![],
            cancelamento: None,
            arquivado: false,
            excluido: None,
            versao_do_registro: 1,
        }
    }

    fn mensal(dia: u8) -> Recorrente {
        regra(
            Prazo::SemFim,
            vec![versao(comp(2026, 1), 3500, Frequencia::Mensal { dia })],
        )
    }

    fn excecao(c: Competencia, e: Excecao) -> ExcecaoGravada {
        ExcecaoGravada {
            id: format!("e{c}"),
            ocorrencia: IdOcorrencia {
                recorrente: "rec".into(),
                competencia: c,
                parcela: None,
            },
            excecao: e,
            quando: "2026-11-01T00:00:00Z".into(),
            autor: Autor::Usuario,
            desfeita: false,
        }
    }

    /// Um pagamento informado vivo da ocorrência de `c`.
    fn pago(c: Competencia, valor: i64) -> PagamentoInformado {
        PagamentoInformado {
            id: format!("p{c}-{valor}"),
            ocorrencia: IdOcorrencia {
                recorrente: "rec".into(),
                competencia: c,
                parcela: None,
            },
            valor: Centavos(valor),
            data: c.dia(5),
            prova: None,
            ordem: None,
            origem: crate::OrigemDoPagamento::Manual,
            autor: Autor::Usuario,
            criado_em: "2026-11-01T00:00:00Z".into(),
            desfeito: false,
        }
    }

    /// Projeta de `de` a `ate` com pagamentos informados e conciliações.
    fn proj_com(
        r: &Recorrente,
        pagamentos: &[PagamentoInformado],
        conciliacoes: &[Conciliacao],
        de: Competencia,
        ate: Competencia,
        inicio: Option<Data>,
    ) -> Vec<Ocorrencia> {
        projetar_competencias_seguindo(
            r,
            &[],
            conciliacoes,
            (0..=de.meses_ate(ate)).map(|i| de.somar_meses(i)),
            HOJE,
            inicio,
            Apoio {
                pagamentos,
                ..Apoio::default()
            },
        )
    }

    fn proj(
        r: &Recorrente,
        e: &[ExcecaoGravada],
        de: Competencia,
        ate: Competencia,
    ) -> Vec<Ocorrencia> {
        projetar(r, e, &[], de, ate, HOJE)
    }

    #[test]
    fn versao_vigente_e_a_de_maior_desde_e_o_id_nao_muda() {
        let mut r = mensal(5);
        r.versoes
            .push(versao(comp(2027, 3), 4000, Frequencia::Mensal { dia: 5 }));
        let o = proj(&r, &[], comp(2027, 1), comp(2027, 5));
        let valores: Vec<_> = o.iter().map(|x| x.previsto).collect();
        assert_eq!(
            valores,
            [3500, 3500, 4000, 4000, 4000].map(|v| Some(Centavos(v)))
        );
        assert_eq!(o[1].id.to_string(), "rec:2027-02");
        assert_eq!(o[2].id.to_string(), "rec:2027-03");
        assert_eq!(o[1].versao, "v2026-01");
        assert_eq!(o[2].versao, "v2027-03");
    }

    #[test]
    fn antes_da_primeira_versao_nao_ha_ocorrencia() {
        let o = proj(&mensal(5), &[], comp(2025, 11), comp(2026, 2));
        assert_eq!(o.len(), 2);
    }

    #[test]
    fn dia_31_vira_o_ultimo_dia_valido_inclusive_bissexto() {
        let o = proj(&mensal(31), &[], comp(2027, 1), comp(2028, 2));
        let dia = |a, m| {
            o.iter()
                .find(|x| x.id.competencia == comp(a, m))
                .map(|x| x.vencimento.dia)
        };
        assert_eq!(dia(2027, 2), Some(28));
        assert_eq!(dia(2028, 2), Some(29));
        assert_eq!(dia(2027, 4), Some(30));
        assert_eq!(dia(2027, 1), Some(31));
    }

    #[test]
    fn trimestral_cobre_a_virada_de_ano() {
        let r = regra(
            Prazo::SemFim,
            vec![versao(
                comp(2026, 1),
                10000,
                Frequencia::CadaNMeses {
                    n: 3,
                    dia: 10,
                    primeira: comp(2026, 11),
                },
            )],
        );
        let o = proj(&r, &[], comp(2026, 10), comp(2027, 12));
        let comps: Vec<_> = o.iter().map(|x| x.id.competencia).collect();
        assert_eq!(
            comps,
            [
                comp(2026, 11),
                comp(2027, 2),
                comp(2027, 5),
                comp(2027, 8),
                comp(2027, 11)
            ]
        );
    }

    #[test]
    fn anual_gera_uma_vez_por_ano() {
        let r = regra(
            Prazo::SemFim,
            vec![versao(
                comp(2026, 1),
                50000,
                Frequencia::Anual { mes: 2, dia: 29 },
            )],
        );
        let o = proj(&r, &[], comp(2026, 1), comp(2029, 12));
        let datas: Vec<_> = o.iter().map(|x| x.vencimento.to_string()).collect();
        assert_eq!(
            datas,
            ["2026-02-28", "2027-02-28", "2028-02-29", "2029-02-28"]
        );
    }

    #[test]
    fn unica_aparece_uma_vez_so() {
        let data = Data::nova(2027, 6, 12).expect("data");
        let r = regra(
            Prazo::SemFim,
            vec![versao(comp(2026, 1), 9000, Frequencia::Unica { data })],
        );
        let o = proj(&r, &[], comp(2026, 11), comp(2056, 10));
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].vencimento, data);
    }

    #[test]
    fn parcelas_geram_exatamente_o_total_numeradas() {
        let r = regra(
            Prazo::Parcelas {
                total: 48,
                primeira: comp(2026, 11),
            },
            vec![versao(
                comp(2026, 1),
                120000,
                Frequencia::Mensal { dia: 10 },
            )],
        );
        let o = proj(&r, &[], comp(2026, 1), comp(2056, 12));
        assert_eq!(o.len(), 48);
        assert_eq!(o[0].parcela, Some((1, 48)));
        assert_eq!(o[47].parcela, Some((48, 48)));
        assert_eq!(o[47].id.competencia, comp(2030, 10));
        assert_eq!(o[47].id.to_string(), "rec:2030-10:p48");
    }

    #[test]
    fn ate_competencia_e_exclusivo_e_desconhecido_vai_ao_fim_marcado() {
        let mut r = mensal(5);
        r.prazo = Prazo::AteCompetencia(comp(2027, 3));
        let o = proj(&r, &[], comp(2027, 1), comp(2027, 6));
        assert_eq!(o.len(), 2);
        r.prazo = Prazo::Desconhecido;
        let o = proj(&r, &[], comp(2027, 1), comp(2027, 6));
        assert_eq!(o.len(), 6);
        assert!(o.iter().all(|x| x.prazo_desconhecido));
    }

    #[test]
    fn pausa_suprime_o_intervalo_e_cancelamento_suprime_dali_em_diante() {
        let mut r = mensal(5);
        r.pausas.push(Pausa {
            id: "p".into(),
            desde: comp(2026, 12),
            ate: Some(comp(2027, 2)),
            motivo: "viagem".into(),
        });
        let o = proj(&r, &[], comp(2026, 11), comp(2027, 3));
        let estados: Vec<_> = o.iter().map(|x| x.estado).collect();
        use EstadoDaOcorrencia::*;
        assert_eq!(
            estados,
            [
                EmAtraso,
                SuprimidaPorPausa,
                SuprimidaPorPausa,
                Prevista,
                Prevista
            ]
        );
        r.cancelamento = Some(Cancelamento {
            desde: comp(2027, 2),
            motivo: "acabou".into(),
            comprovado: false,
        });
        let o = proj(&r, &[], comp(2027, 1), comp(2027, 3));
        assert_eq!(
            o.iter().map(|x| x.estado).collect::<Vec<_>>(),
            [
                SuprimidaPorPausa,
                SuprimidaPorCancelamento,
                SuprimidaPorCancelamento
            ]
        );
    }

    #[test]
    fn supressao_nao_esconde_o_que_tem_pago_informado_ou_conciliacao_confirmada() {
        let mut r = mensal(5);
        r.pausas.push(Pausa {
            id: "p".into(),
            desde: comp(2026, 12),
            ate: None,
            motivo: "x".into(),
        });
        let p = [pago(comp(2026, 12), 3500)];
        let c = [Conciliacao {
            ocorrencia: IdOcorrencia {
                recorrente: "rec".into(),
                competencia: comp(2027, 1),
                parcela: None,
            },
            movimento: "pluggy:txn_1".into(),
            valor: Centavos(3500),
            data: Data::nova(2027, 1, 5).expect("data"),
            confirmada: true,
        }];
        let o = proj_com(&r, &p, &c, comp(2026, 12), comp(2027, 2), None);
        use EstadoDaOcorrencia::*;
        assert_eq!(
            o.iter().map(|x| x.estado).collect::<Vec<_>>(),
            [PagoInformado, Conciliada, SuprimidaPorPausa]
        );
        // sugestão (não confirmada) não segura a ocorrência suprimida
        let sugestao = [Conciliacao {
            confirmada: false,
            ..c[0].clone()
        }];
        let o = projetar(&r, &[], &sugestao, comp(2027, 1), comp(2027, 1), HOJE);
        assert_eq!(o[0].estado, SuprimidaPorPausa);
        assert!(o[0].sugestao_de_conciliacao);
    }

    #[test]
    fn adiar_com_data_muda_o_vencimento_e_guarda_o_original() {
        let r = mensal(5);
        let nova = Data::nova(2027, 1, 20).expect("data");
        let e = [excecao(
            comp(2027, 1),
            Excecao::Adiar {
                nova_data: Some(nova),
            },
        )];
        let o = proj(&r, &e, comp(2027, 1), comp(2027, 1));
        assert_eq!(o[0].vencimento, nova);
        assert_eq!(o[0].vencimento_original.dia, 5);
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Adiada);
    }

    #[test]
    fn adiar_sem_data_continua_devida_e_vira_atraso_depois_do_original() {
        let r = mensal(5);
        let e = [
            excecao(comp(2026, 10), Excecao::Adiar { nova_data: None }),
            excecao(comp(2026, 12), Excecao::Adiar { nova_data: None }),
        ];
        let o = proj(&r, &e, comp(2026, 10), comp(2026, 12));
        assert_eq!(o[0].estado, EstadoDaOcorrencia::EmAtraso);
        assert_eq!(o[2].estado, EstadoDaOcorrencia::Adiada);
        assert_eq!(o[2].vencimento, o[2].vencimento_original);
    }

    #[test]
    fn dispensar_valor_so_deste_mes_e_excecao_desfeita() {
        let r = mensal(5);
        let mut desfeita = excecao(
            comp(2027, 3),
            Excecao::ValorSoDesteMes { valor: Centavos(1) },
        );
        desfeita.desfeita = true;
        let e = [
            excecao(
                comp(2027, 1),
                Excecao::Dispensar {
                    motivo: "brinde".into(),
                },
            ),
            excecao(
                comp(2027, 2),
                Excecao::ValorSoDesteMes {
                    valor: Centavos(5000),
                },
            ),
            desfeita,
        ];
        let o = proj(&r, &e, comp(2027, 1), comp(2027, 3));
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Dispensada);
        assert_eq!(o[1].previsto, Some(Centavos(5000)));
        assert_eq!(o[2].previsto, Some(Centavos(3500)));
    }

    #[test]
    fn estados_pago_parcial_atraso_e_futuro_nao_herda_pago() {
        let r = mensal(5);
        let p = [pago(comp(2026, 10), 3500), pago(comp(2026, 9), 1000)];
        let o = proj_com(&r, &p, &[], comp(2026, 8), comp(2026, 12), None);
        use EstadoDaOcorrencia::*;
        let estados: Vec<_> = o.iter().map(|x| x.estado).collect();
        assert_eq!(
            estados,
            [EmAtraso, Parcial, PagoInformado, EmAtraso, Prevista]
        );
        // pago em outubro não aparece em novembro nem no futuro
        assert_eq!(o[3].pago_informado, None);
        assert_eq!(o[4].pago_informado, None);
    }

    #[test]
    fn sem_valor_nunca_vira_zero_e_vencida_hoje_ainda_nao_e_atraso() {
        let mut r = mensal(16);
        r.versoes[0].valor = None;
        let o = proj(&r, &[], comp(2026, 11), comp(2026, 11));
        assert_eq!(o[0].previsto, None);
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Prevista);
    }

    #[test]
    fn conciliacao_menor_que_o_previsto_e_parcial_e_sugestao_marca_sem_pagar() {
        let r = mensal(5);
        let id = IdOcorrencia {
            recorrente: "rec".into(),
            competencia: comp(2027, 1),
            parcela: None,
        };
        let c = |confirmada, valor| Conciliacao {
            ocorrencia: id.clone(),
            movimento: format!("m{valor}"),
            valor: Centavos(valor),
            data: Data::nova(2027, 1, 5).expect("data"),
            confirmada,
        };
        let o = projetar(
            &r,
            &[],
            &[c(true, 1000)],
            comp(2027, 1),
            comp(2027, 1),
            HOJE,
        );
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Parcial);
        assert_eq!(o[0].conciliado, Some(Centavos(1000)));
        let o = projetar(
            &r,
            &[],
            &[c(false, 3500)],
            comp(2027, 1),
            comp(2027, 1),
            HOJE,
        );
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Prevista);
        assert!(o[0].sugestao_de_conciliacao);
        assert_eq!(o[0].conciliado, None);
    }

    #[test]
    fn reprojetar_da_os_mesmos_ids_e_totais() {
        let r = mensal(31);
        let a = proj(&r, &[], comp(2026, 11), comp(2056, 10));
        let b = proj(&r, &[], comp(2026, 11), comp(2056, 10));
        assert_eq!(a, b);
        assert_eq!(a.len(), 360);
    }

    #[test]
    fn antes_do_inicio_do_acompanhamento_nada_atrasa_salvo_adiar() {
        let r = mensal(5);
        let e = [excecao(comp(2026, 9), Excecao::Adiar { nova_data: None })];
        let o = projetar_desde(
            &r,
            &e,
            &[],
            comp(2026, 9),
            comp(2026, 12),
            HOJE,
            Some(Data::nova(2026, 11, 1).expect("data")),
        );
        use EstadoDaOcorrencia::*;
        let estados: Vec<_> = o.iter().map(|x| x.estado).collect();
        // setembro (adiada sem data) segue as regras de sempre; outubro não atrasa.
        assert_eq!(estados, [EmAtraso, Prevista, EmAtraso, Prevista]);
        // Pago informado antes do início continua valendo.
        let p = [pago(comp(2026, 10), 3500)];
        let o = proj_com(
            &r,
            &p,
            &[],
            comp(2026, 10),
            comp(2026, 10),
            Some(Data::nova(2026, 11, 1).expect("data")),
        );
        assert_eq!(o[0].estado, PagoInformado);
    }

    #[test]
    fn pagamentos_informados_somam_e_desfeito_nao_conta() {
        let r = mensal(5);
        let mut desfeito = pago(comp(2026, 12), 999);
        desfeito.desfeito = true;
        let p = [
            pago(comp(2026, 12), 1000),
            pago(comp(2026, 12), 1500),
            desfeito,
        ];
        let o = proj_com(&r, &p, &[], comp(2026, 12), comp(2026, 12), None);
        assert_eq!(o[0].pago_informado, Some(Centavos(2500)));
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Parcial);
        assert_eq!(o[0].falta(), Some(Centavos(1000)));
        let p = [pago(comp(2026, 12), 1000), pago(comp(2026, 12), 2500)];
        let o = proj_com(&r, &p, &[], comp(2026, 12), comp(2026, 12), None);
        assert_eq!(o[0].estado, EstadoDaOcorrencia::PagoInformado);
        assert_eq!(o[0].falta(), Some(Centavos(0)));
    }

    #[test]
    fn excecao_pago_informado_legada_nao_vale_mais() {
        let r = mensal(5);
        let e = [excecao(
            comp(2026, 12),
            Excecao::PagoInformado {
                valor: Centavos(3500),
                data: None,
            },
        )];
        let o = proj(&r, &e, comp(2026, 12), comp(2026, 12));
        assert_eq!(o[0].pago_informado, None);
        assert_eq!(o[0].estado, EstadoDaOcorrencia::Prevista);
    }

    /// Previsto 100, com o informado e o conciliado dados: (estado, falta, a conferir).
    fn caso(
        informado: Option<i64>,
        conciliado: Option<i64>,
    ) -> (EstadoDaOcorrencia, Option<Centavos>, Centavos) {
        let r = regra(
            Prazo::SemFim,
            vec![versao(comp(2026, 1), 100, Frequencia::Mensal { dia: 5 })],
        );
        let c = comp(2026, 12);
        let p: Vec<_> = informado.map(|v| pago(c, v)).into_iter().collect();
        let x: Vec<_> = conciliado
            .map(|v| Conciliacao {
                ocorrencia: p
                    .first()
                    .map_or_else(|| pago(c, 1).ocorrencia, |q| q.ocorrencia.clone()),
                movimento: "pluggy:txn_x".into(),
                valor: Centavos(v),
                data: c.dia(5),
                confirmada: true,
            })
            .into_iter()
            .collect();
        let o = proj_com(&r, &p, &x, c, c, None).remove(0);
        (o.estado, o.falta(), o.a_conferir())
    }

    #[test]
    fn informado_nao_conta_duas_vezes_com_o_conciliado() {
        use EstadoDaOcorrencia::*;
        // Previsto 100, informado 100, conciliado 100: falta 0 (não −100) e nada a conferir.
        assert_eq!(
            caso(Some(100), Some(100)),
            (Conciliada, Some(Centavos(0)), Centavos(0))
        );
        // Informado 100 e conciliado 40: falta 0 e 60 a conferir.
        assert_eq!(
            caso(Some(100), Some(40)),
            (PagoInformado, Some(Centavos(0)), Centavos(60))
        );
        // Só conciliado 40: falta 60 e nada a conferir.
        assert_eq!(
            caso(None, Some(40)),
            (Parcial, Some(Centavos(60)), Centavos(0))
        );
        // Informado 30 e conciliado 40: o maior vale, e o conciliado já cobre o informado.
        assert_eq!(
            caso(Some(30), Some(40)),
            (Parcial, Some(Centavos(60)), Centavos(0))
        );
        // Informado a mais que o previsto: falta 0, e só o previsto fica a conferir.
        assert_eq!(
            caso(Some(150), None),
            (PagoInformado, Some(Centavos(0)), Centavos(100))
        );
        assert_eq!(
            caso(Some(150), Some(40)),
            (PagoInformado, Some(Centavos(0)), Centavos(60))
        );
        // Nada pago: a falta é o previsto inteiro.
        assert_eq!(
            caso(None, None),
            (Prevista, Some(Centavos(100)), Centavos(0))
        );
    }

    #[test]
    fn a_conferir_sem_previsto_usa_o_informado() {
        let mut r = mensal(5);
        r.versoes[0].valor = None;
        let p = [pago(comp(2026, 12), 700)];
        let o = proj_com(&r, &p, &[], comp(2026, 12), comp(2026, 12), None).remove(0);
        assert_eq!(o.previsto, None);
        assert_eq!(o.a_conferir(), Centavos(700));
        assert_eq!(o.falta(), Some(Centavos(0)));
    }
}
