//! O modelo da tela **Ciclo** (spec 19, §4), sem egui: as linhas do ciclo, o dinheiro dia a
//! dia, a manchete, os grupos com subtotal e as luzes de cada prova.
//!
//! As luzes vêm do motor de vigias ([`luzes_da_ocorrencia`]). A ronda ([`Ronda`]) vem do
//! resumo da última rodada ([`crate::ronda`]) e das perguntas abertas.

use sbf_planejamento::{
    Centavos, Data, EstadoDaOcorrencia, IdOcorrencia, LuzDaProva, Natureza, Ocorrencia, Saldo,
    Sentido,
};

use crate::controle;
use crate::formato;

/// O sinal de um tipo de prova numa ocorrência.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Luz {
    SemVigia,
    Achou,
    Procurando,
    /// A fonte está sem coleta recente: não dá para saber.
    Cega {
        dias: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Luzes {
    pub banco: Luz,
    pub documento: Luz,
}

/// Para onde vai o dinheiro de uma linha.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fluxo {
    Saida,
    Entrada,
    /// Desconto em folha e compra no cartão: não passam pelo caixa.
    ForaDoCaixa,
}

/// Uma ocorrência como a tela a mostra.
#[derive(Debug, Clone, PartialEq)]
pub struct LinhaDoCiclo {
    pub id: IdOcorrencia,
    pub nome: String,
    pub grupo: String,
    /// O dia em que o dinheiro se move: o da prova, o do pagamento informado ou o vencimento.
    pub dia: Data,
    pub vencimento: Data,
    /// O previsto; sem valor, zero (com [`Self::sem_valor`]).
    pub valor: Centavos,
    pub sem_valor: bool,
    pub estimado: bool,
    pub fluxo: Fluxo,
    pub banco: Luz,
    pub documento: Luz,
    /// O pago informado passa do conciliado: fica a conferir.
    pub informado: bool,
    /// O que ainda falta sair (ou entrar): o previsto menos o já pago.
    pub a_pagar: Centavos,
    /// Venceu sem pagamento conhecido.
    pub atrasada: bool,
    /// Veio de um ciclo anterior (entra no dinheiro de hoje, não no "falta pagar").
    pub de_antes: bool,
    /// Pausada, cancelada ou dispensada: aparece, mas não pesa.
    pub suprimida: bool,
}

impl LinhaDoCiclo {
    pub fn provada(&self) -> bool {
        self.banco == Luz::Achou
    }

    /// Ainda entra no total e no dinheiro.
    fn pesa(&self) -> bool {
        !self.suprimida && self.fluxo != Fluxo::ForaDoCaixa
    }
}

fn fluxo_de(n: Natureza) -> Fluxo {
    match n {
        Natureza::Saida
        | Natureza::Passagem {
            sentido: Sentido::Saida,
        } => Fluxo::Saida,
        Natureza::Entrada
        | Natureza::Passagem {
            sentido: Sentido::Entrada,
        } => Fluxo::Entrada,
        Natureza::DescontoEmFolha | Natureza::DentroDaFatura => Fluxo::ForaDoCaixa,
    }
}

/// As luzes da linha: as que o motor de vigias calculou (spec 19 §3). Sem elas (um
/// planejamento sem vigias), só o que já está provado acende.
pub fn luzes_da_ocorrencia(
    o: &Ocorrencia,
    motor: Option<sbf_planejamento::Luzes>,
    documentado: bool,
) -> Luzes {
    let de = |l: LuzDaProva| match l {
        LuzDaProva::SemVigia => Luz::SemVigia,
        LuzDaProva::Achou => Luz::Achou,
        LuzDaProva::Procurando => Luz::Procurando,
        LuzDaProva::Cega { dias } => Luz::Cega { dias },
    };
    let achou = |sim: bool| if sim { Luz::Achou } else { Luz::SemVigia };
    match motor {
        Some(l) => Luzes {
            banco: de(l.banco),
            documento: de(l.documento),
        },
        None => Luzes {
            banco: achou(o.conciliado.is_some()),
            documento: achou(documentado),
        },
    }
}

/// Monta a linha. `pago_em` é o dia da prova (conciliação) ou do pagamento informado.
pub fn linha(o: &Ocorrencia, luzes: Luzes, pago_em: Option<Data>) -> LinhaDoCiclo {
    let pago = o
        .pago_informado
        .unwrap_or_default()
        .max(o.conciliado.unwrap_or_default());
    let previsto = o.previsto.unwrap_or_default();
    let suprimida = controle::suprimida(o.estado) || o.estado == EstadoDaOcorrencia::Dispensada;
    let a_pagar = if suprimida {
        Centavos::ZERO
    } else {
        (previsto - pago).ou_zero()
    };
    LinhaDoCiclo {
        id: o.id.clone(),
        nome: match o.parcela {
            Some((n, t)) => format!("{} ({n}/{t})", o.nome),
            None => o.nome.clone(),
        },
        grupo: o.grupo.clone(),
        dia: pago_em.unwrap_or(o.vencimento),
        vencimento: o.vencimento,
        valor: previsto,
        sem_valor: o.previsto.is_none(),
        estimado: o.certeza == sbf_planejamento::Certeza::Estimado,
        fluxo: fluxo_de(o.natureza),
        banco: luzes.banco,
        documento: luzes.documento,
        informado: o.pago_informado.unwrap_or_default() > o.conciliado.unwrap_or_default(),
        a_pagar,
        atrasada: o.estado == EstadoDaOcorrencia::EmAtraso,
        de_antes: false,
        suprimida,
    }
}

/// O dinheiro que se move por uma linha, com sinal: entrada soma, saída tira.
fn com_sinal(f: Fluxo, v: Centavos) -> i64 {
    match f {
        Fluxo::Entrada => v.0,
        Fluxo::Saida => -v.0,
        Fluxo::ForaDoCaixa => 0,
    }
}

/// O saldo no fim de cada dia do ciclo, de `inicio` a `fim`.
///
/// `saldo_inicial` é o que a última coleta viu, portanto já reflete o que está provado: o
/// provado só reconstrói os dias passados e não desconta de novo. O informado e não provado
/// ainda sai. O vencido e não pago entra em hoje. A entrada que venceu sem prova não conta:
/// se caiu no banco, o saldo já a tem; se não caiu, não é certa.
pub fn saldo_por_dia(
    saldo_inicial: Centavos,
    linhas: &[LinhaDoCiclo],
    hoje: Data,
    inicio: Data,
    fim: Data,
) -> Vec<Centavos> {
    // Movimentos pendentes (ainda não refletidos no saldo), com o dia em que caem.
    let mut pendentes: Vec<(Data, i64)> = Vec::new();
    // Movimentos já refletidos no saldo, para reconstruir o passado.
    let mut refletidos: Vec<(Data, i64)> = Vec::new();
    for l in linhas.iter().filter(|l| l.pesa()) {
        if l.provada() {
            let pago = (l.valor - l.a_pagar).ou_zero();
            refletidos.push((l.dia.min(hoje), com_sinal(l.fluxo, pago)));
        }
        if entrada_sem_prova(l, hoje) {
            continue;
        }
        let informado = if l.informado && !l.provada() {
            (l.valor - l.a_pagar).ou_zero()
        } else {
            Centavos::ZERO
        };
        if informado.0 > 0 {
            pendentes.push((l.dia.max(hoje), com_sinal(l.fluxo, informado)));
        }
        if l.a_pagar.0 > 0 {
            pendentes.push((l.vencimento.max(hoje), com_sinal(l.fluxo, l.a_pagar)));
        }
    }
    let dias = inicio.dias_ate(fim).max(0);
    (0..=dias)
        .map(|n| {
            let d = inicio.somar_dias(n);
            let mut s = saldo_inicial.0;
            if d < hoje {
                s -= refletidos
                    .iter()
                    .filter(|(quando, _)| *quando > d)
                    .map(|(_, v)| v)
                    .sum::<i64>();
            } else {
                s += pendentes
                    .iter()
                    .filter(|(quando, _)| *quando <= d)
                    .map(|(_, v)| v)
                    .sum::<i64>();
            }
            Centavos(s)
        })
        .collect()
}

/// Entrada que já devia ter caído e ninguém provou.
fn entrada_sem_prova(l: &LinhaDoCiclo, hoje: Data) -> bool {
    l.fluxo == Fluxo::Entrada && !l.provada() && l.vencimento < hoje
}

/// As entradas vencidas sem prova, da mais antiga para a mais nova.
pub fn entradas_sem_prova(linhas: &[LinhaDoCiclo], hoje: Data) -> Vec<&LinhaDoCiclo> {
    let mut v: Vec<&LinhaDoCiclo> = linhas
        .iter()
        .filter(|l| {
            l.pesa()
                && entrada_sem_prova(l, hoje)
                && (l.a_pagar.0 > 0 || l.informado || l.sem_valor)
        })
        .collect();
    v.sort_by_key(|l| l.vencimento);
    v
}

/// A frase sobre essas entradas; `None` sem nenhuma.
pub fn falta_provar_entrada(entradas: &[&LinhaDoCiclo]) -> Option<String> {
    let resto = match entradas {
        [] => return None,
        [a] => a.nome.clone(),
        [a, b] => format!("{} e de {}", a.nome, b.nome),
        [a, outras @ ..] => format!("{} e de mais {} entradas", a.nome, outras.len()),
    };
    Some(format!("Falta provar a entrada de {resto}."))
}

/// O que falta pagar neste ciclo (as saídas dele, sem o que veio de antes).
pub fn falta_pagar(linhas: &[LinhaDoCiclo]) -> Centavos {
    linhas
        .iter()
        .filter(|l| l.pesa() && !l.de_antes && l.fluxo == Fluxo::Saida && !l.provada())
        .map(|l| l.a_pagar)
        .sum()
}

/// Alguma saída aberta sem valor, ou com valor estimado: o total é estimativa.
pub fn falta_e_estimativa(linhas: &[LinhaDoCiclo]) -> bool {
    linhas.iter().any(|l| {
        l.pesa()
            && !l.de_antes
            && l.fluxo == Fluxo::Saida
            && !l.provada()
            && (l.sem_valor || l.estimado)
    })
}

/// Onde o dinheiro acaba dentro do ciclo, de hoje em diante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Buraco {
    /// O primeiro dia negativo.
    pub dia: Data,
    /// O menor saldo de hoje em diante.
    pub fundo: Centavos,
}

pub fn buraco(saldos: &[Centavos], inicio: Data, hoje: Data) -> Option<Buraco> {
    let de = usize::try_from(inicio.dias_ate(hoje).max(0)).unwrap_or(0);
    let resto = saldos.get(de..)?;
    let primeiro = resto.iter().position(|s| s.0 < 0)?;
    Some(Buraco {
        dia: inicio.somar_dias(i64::try_from(de + primeiro).ok()?),
        fundo: resto.iter().copied().min()?,
    })
}

const MESES: [&str; 12] = [
    "janeiro",
    "fevereiro",
    "março",
    "abril",
    "maio",
    "junho",
    "julho",
    "agosto",
    "setembro",
    "outubro",
    "novembro",
    "dezembro",
];

pub fn nome_do_mes(mes: u8) -> &'static str {
    MESES
        .get(usize::from(mes.saturating_sub(1)))
        .copied()
        .unwrap_or("")
}

/// `10/01`.
pub fn dia_mes(d: Data) -> String {
    format!("{:02}/{:02}", d.dia, d.mes)
}

/// `R$ 1.234,56`, com o sinal de menos tipográfico.
pub fn reais(c: Centavos) -> String {
    let t = formato::dinheiro(c.0.saturating_abs());
    if c.0 < 0 { format!("−{t}") } else { t }
}

/// As saídas vencidas sem prova, da mais antiga para a mais nova.
pub fn vencidas_sem_prova(linhas: &[LinhaDoCiclo], hoje: Data) -> Vec<&LinhaDoCiclo> {
    let mut v: Vec<&LinhaDoCiclo> = linhas
        .iter()
        .filter(|l| {
            l.pesa()
                && l.fluxo == Fluxo::Saida
                && !l.provada()
                && l.vencimento < hoje
                && l.a_pagar.0 > 0
        })
        .collect();
    v.sort_by_key(|l| l.vencimento);
    v
}

/// A frase sob a manchete quando o saldo não cobre o que venceu; `None` se cobre.
pub fn saldo_nao_cobre(saldo: Centavos, vencidas: &[&LinhaDoCiclo]) -> Option<String> {
    let soma: Centavos = vencidas.iter().map(|l| l.a_pagar).sum();
    if soma.0 <= 0 || soma <= saldo {
        return None;
    }
    let contas = match vencidas.len() {
        1 => "1 conta vencida sem prova soma".to_owned(),
        n => format!("{n} contas vencidas sem prova somam"),
    };
    Some(format!(
        "{contas} {}. Se já pagou, falta a prova.",
        reais(soma)
    ))
}

/// A frase grande da faixa. `saldo` é o das contas hoje e `saldos` a saída de
/// [`saldo_por_dia`]; `None` sem saldo.
pub fn manchete(
    saldo: Option<Centavos>,
    saldos: Option<&[Centavos]>,
    linhas: &[LinhaDoCiclo],
    inicio: Data,
    hoje: Data,
) -> String {
    let (Some(saldo), Some(saldos)) = (saldo, saldos) else {
        return "Falta o saldo da conta para prever o ciclo.".to_owned();
    };
    let Some(b) = buraco(saldos, inicio, hoje) else {
        return "O dinheiro chega até o fim do ciclo.".to_owned();
    };
    if b.dia == hoje && saldo_nao_cobre(saldo, &vencidas_sem_prova(linhas, hoje)).is_some() {
        return "O saldo não cobre o que já venceu.".to_owned();
    }
    let base = format!(
        "O dinheiro acaba em {} de {}",
        b.dia.dia,
        nome_do_mes(b.dia.mes)
    );
    // A próxima entrada grande depois do buraco é o que o fecha.
    let entrada = linhas
        .iter()
        .filter(|l| l.pesa() && l.fluxo == Fluxo::Entrada && !l.provada() && l.vencimento > b.dia)
        .max_by_key(|l| l.a_pagar);
    match entrada {
        Some(e) => {
            let n = b.dia.dias_ate(e.vencimento);
            let dias = if n == 1 { "dia" } else { "dias" };
            let nome = e.nome.to_lowercase();
            let o_que = if nome.contains("salário") || nome.contains("salario") {
                "do salário"
            } else {
                "da próxima entrada"
            };
            format!("{base}, {n} {dias} antes {o_que}.")
        }
        None => format!("{base}."),
    }
}

/// Um grupo da planilha.
#[derive(Debug, Clone, PartialEq)]
pub struct GrupoDoCiclo {
    pub nome: String,
    pub abertas: Vec<LinhaDoCiclo>,
    pub provadas: Vec<LinhaDoCiclo>,
}

impl GrupoDoCiclo {
    /// O texto à direita do nome do grupo.
    pub fn subtotal(&self) -> String {
        let falta: Centavos = self
            .abertas
            .iter()
            .filter(|l| l.pesa())
            .map(|l| l.a_pagar)
            .sum();
        if falta.0 > 0 {
            let entradas = self.abertas.iter().all(|l| l.fluxo == Fluxo::Entrada);
            let verbo = if entradas { "a receber" } else { "falta" };
            format!("{verbo} {}", reais(falta))
        } else if self.abertas.iter().any(|l| l.informado) {
            "a conferir".to_owned()
        } else if self.abertas.iter().any(|l| l.sem_valor) {
            "sem valor".to_owned()
        } else if self.abertas.is_empty() {
            "tudo provado".to_owned()
        } else {
            String::new()
        }
    }
}

/// Junta as linhas por grupo, na ordem em que os grupos aparecem (a de prioridade). Dentro do
/// grupo, as abertas por vencimento; as provadas à parte.
pub fn grupos(linhas: &[LinhaDoCiclo]) -> Vec<GrupoDoCiclo> {
    let mut v: Vec<GrupoDoCiclo> = Vec::new();
    for l in linhas.iter().filter(|l| !l.de_antes) {
        let i = match v.iter().position(|g| g.nome == l.grupo) {
            Some(i) => i,
            None => {
                v.push(GrupoDoCiclo {
                    nome: l.grupo.clone(),
                    abertas: Vec::new(),
                    provadas: Vec::new(),
                });
                v.len() - 1
            }
        };
        if l.provada() {
            v[i].provadas.push(l.clone());
        } else {
            v[i].abertas.push(l.clone());
        }
    }
    for g in &mut v {
        g.abertas.sort_by_key(|l| l.vencimento);
        g.provadas.sort_by_key(|l| l.dia);
    }
    v
}

/// O que os vigias trouxeram na última rodada e o que ficou para o usuário decidir.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ronda {
    /// Os nomes dos compromissos cujo pagamento foi achado.
    pub achados: Vec<String>,
    /// O dia da rodada; `None` sem rodada conhecida.
    pub quando: Option<Data>,
    /// A rodada acabou de ser pedida por esta janela.
    pub agora: bool,
    pub perguntas: usize,
}

impl Ronda {
    /// A frase da faixa; `None` sem nada a dizer.
    pub fn frase(&self, hoje: Data) -> Option<String> {
        let desde = match self.quando {
            _ if self.agora => "Agora mesmo".to_owned(),
            None => "Desde a última visita".to_owned(),
            Some(d) if d == hoje => "Hoje".to_owned(),
            Some(d) if d.dias_ate(hoje) == 1 => "Desde ontem".to_owned(),
            Some(d) => format!("Desde {}", dia_mes(d)),
        };
        if self.achados.is_empty() {
            if self.agora {
                return Some("Nada novo no banco nem no e-mail desde a última coleta.".to_owned());
            }
            return (self.perguntas > 0)
                .then(|| "Os vigias não acharam nada novo desde a última visita.".to_owned());
        }
        let n = self.achados.len();
        let pagamentos = if n == 1 { "pagamento" } else { "pagamentos" };
        let nomes = match self.achados.split_last() {
            Some((ultimo, [])) => ultimo.clone(),
            Some((ultimo, antes)) => format!("{} e {ultimo}", antes.join(", ")),
            None => String::new(),
        };
        Some(format!(
            "{desde} os vigias acharam {n} {pagamentos}: {nomes}."
        ))
    }
}

/// Há saldo coletado há mais de um dia e que pesa no total: a linha do dinheiro é incerta.
/// Devolve o dia da coleta mais velha.
pub fn saldo_velho(saldos: &[Saldo], hoje: Data) -> Option<Data> {
    saldos
        .iter()
        .filter(|s| s.valor.0 != 0 && controle::saldo_desatualizado(s, hoje))
        .filter_map(|s| s.quando.get(..10).and_then(Data::de_iso))
        .min()
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_planejamento::Competencia;

    fn d(t: &str) -> Data {
        Data::de_iso(t).expect("data")
    }

    fn l(nome: &str, venc: &str, valor: i64, fluxo: Fluxo) -> LinhaDoCiclo {
        LinhaDoCiclo {
            id: IdOcorrencia {
                recorrente: nome.into(),
                competencia: Competencia { ano: 2026, mes: 12 },
                parcela: None,
            },
            nome: nome.into(),
            grupo: "Lar".into(),
            dia: d(venc),
            vencimento: d(venc),
            valor: Centavos(valor),
            sem_valor: false,
            estimado: false,
            fluxo,
            banco: Luz::Procurando,
            documento: Luz::SemVigia,
            informado: false,
            a_pagar: Centavos(valor),
            atrasada: false,
            de_antes: false,
            suprimida: false,
        }
    }

    fn provada(mut x: LinhaDoCiclo) -> LinhaDoCiclo {
        x.banco = Luz::Achou;
        x.a_pagar = Centavos::ZERO;
        x
    }

    const INI: &str = "2026-12-20";
    const HOJE: &str = "2026-12-23";
    const FIM: &str = "2027-01-19";

    fn saldos(inicial: i64, v: &[LinhaDoCiclo]) -> Vec<Centavos> {
        saldo_por_dia(Centavos(inicial), v, d(HOJE), d(INI), d(FIM))
    }

    fn no_dia(v: &[Centavos], t: &str) -> i64 {
        v[usize::try_from(d(INI).dias_ate(d(t))).expect("dentro")].0
    }

    #[test]
    fn provado_nao_desconta_de_novo_e_reconstroi_o_passado() {
        let v = saldos(
            100_000,
            &[provada(l("diarista", "2026-12-21", 30_000, Fluxo::Saida))],
        );
        assert_eq!(no_dia(&v, "2026-12-20"), 130_000);
        assert_eq!(no_dia(&v, "2026-12-21"), 100_000);
        assert_eq!(no_dia(&v, HOJE), 100_000);
        assert_eq!(no_dia(&v, FIM), 100_000);
    }

    #[test]
    fn vencido_e_nao_pago_entra_em_hoje() {
        let v = saldos(100_000, &[l("agua", "2026-12-21", 10_000, Fluxo::Saida)]);
        assert_eq!(no_dia(&v, "2026-12-22"), 100_000);
        assert_eq!(no_dia(&v, HOJE), 90_000);
    }

    #[test]
    fn entrada_vencida_sem_prova_nao_conta_e_a_frase_a_nomeia() {
        let salario = l("Salário", "2026-12-21", 500_000, Fluxo::Entrada);
        let mut dito = l("Vaga", "2026-12-22", 35_000, Fluxo::Entrada);
        dito.informado = true;
        dito.a_pagar = Centavos::ZERO;
        let de_hoje = l("Reembolso", HOJE, 1_000, Fluxo::Entrada);
        let v = [dito, salario, de_hoje];
        let s = saldos(100_000, &v);
        assert_eq!(no_dia(&s, HOJE), 101_000, "só a de hoje ainda pode cair");
        assert_eq!(no_dia(&s, FIM), 101_000);
        let abertas = entradas_sem_prova(&v, d(HOJE));
        assert_eq!(
            falta_provar_entrada(&abertas).as_deref(),
            Some("Falta provar a entrada de Salário e de Vaga.")
        );
        let provado = [provada(l("Salário", "2026-12-21", 500_000, Fluxo::Entrada))];
        assert_eq!(
            falta_provar_entrada(&entradas_sem_prova(&provado, d(HOJE))),
            None
        );
    }

    #[test]
    fn informado_nao_provado_sai_do_saldo() {
        let mut x = l("gas", "2026-12-28", 6_000, Fluxo::Saida);
        x.informado = true;
        x.a_pagar = Centavos::ZERO;
        x.dia = d("2026-12-22");
        let v = saldos(100_000, &[x]);
        assert_eq!(no_dia(&v, HOJE), 94_000);
        assert_eq!(no_dia(&v, FIM), 94_000);
    }

    #[test]
    fn folha_e_suprimida_nao_mexem_no_dinheiro() {
        let folha = l("previdencia", "2026-12-28", 9_000, Fluxo::ForaDoCaixa);
        let mut pausada = l("streaming", "2026-12-28", 9_000, Fluxo::Saida);
        pausada.suprimida = true;
        let v = saldos(1_000, &[folha, pausada]);
        assert!(v.iter().all(|s| s.0 == 1_000));
    }

    fn frase(inicial: i64, v: &[LinhaDoCiclo]) -> String {
        let s = saldos(inicial, v);
        manchete(Some(Centavos(inicial)), Some(&s), v, d(INI), d(HOJE))
    }

    #[test]
    fn manchete_quando_o_saldo_nao_cobre_o_vencido() {
        let agua = l("agua", "2026-12-21", 150_000, Fluxo::Saida);
        let gas = l("gas", "2026-12-22", 50_000, Fluxo::Saida);
        let casa = l("casa", "2027-01-10", 200_000, Fluxo::Saida);
        for v in [vec![gas.clone(), agua.clone()], vec![casa, gas, agua]] {
            assert_eq!(frase(100_000, &v), "O saldo não cobre o que já venceu.");
            let vencidas = vencidas_sem_prova(&v, d(HOJE));
            assert_eq!(vencidas[0].nome, "agua", "a mais antiga primeiro");
            assert_eq!(
                saldo_nao_cobre(Centavos(100_000), &vencidas).as_deref(),
                Some("2 contas vencidas sem prova somam R$ 2.000,00. Se já pagou, falta a prova.")
            );
            assert_eq!(saldo_nao_cobre(Centavos(200_000), &vencidas), None);
        }
    }

    #[test]
    fn vencido_que_o_saldo_cobre_deixa_a_manchete_do_futuro() {
        let agua = l("agua", "2026-12-21", 10_000, Fluxo::Saida);
        let casa = l("casa", "2027-01-10", 200_000, Fluxo::Saida);
        assert_eq!(
            frase(100_000, &[agua, casa]),
            "O dinheiro acaba em 10 de janeiro."
        );
    }

    #[test]
    fn manchete_tem_os_tres_casos() {
        let casa = l("casa", "2027-01-10", 200_000, Fluxo::Saida);
        let salario = l("Salário", "2027-01-15", 500_000, Fluxo::Entrada);
        let v = [casa, salario];
        assert_eq!(
            frase(100_000, &v),
            "O dinheiro acaba em 10 de janeiro, 5 dias antes do salário."
        );
        assert_eq!(frase(900_000, &v), "O dinheiro chega até o fim do ciclo.");
        assert_eq!(
            manchete(None, None, &v, d(INI), d(HOJE)),
            "Falta o saldo da conta para prever o ciclo."
        );
    }

    #[test]
    fn manchete_no_singular_e_sem_entrada() {
        let casa = l("casa", "2027-01-14", 200_000, Fluxo::Saida);
        let salario = l("Salário", "2027-01-15", 500_000, Fluxo::Entrada);
        let v = [casa.clone(), salario];
        assert_eq!(
            frase(100_000, &v),
            "O dinheiro acaba em 14 de janeiro, 1 dia antes do salário."
        );
        let v = [casa];
        assert_eq!(frase(100_000, &v), "O dinheiro acaba em 14 de janeiro.");
    }

    #[test]
    fn falta_pagar_desconta_o_informado_e_ignora_o_de_antes() {
        let mut parcial = l("energia", "2026-12-28", 30_000, Fluxo::Saida);
        parcial.a_pagar = Centavos(10_000);
        parcial.informado = true;
        let mut velha = l("iptu", "2026-11-10", 99_000, Fluxo::Saida);
        velha.de_antes = true;
        let v = [
            parcial,
            velha,
            l("salario", "2027-01-15", 500_000, Fluxo::Entrada),
            provada(l("musica", "2026-12-21", 2_000, Fluxo::Saida)),
        ];
        assert_eq!(falta_pagar(&v), Centavos(10_000));
    }

    #[test]
    fn grupos_separam_as_provadas_e_dizem_o_subtotal() {
        let mut aluguel = l("vaga", "2027-01-04", 35_000, Fluxo::Entrada);
        aluguel.grupo = "Entradas".into();
        let mut feito = provada(l("musica", "2026-12-21", 2_000, Fluxo::Saida));
        feito.grupo = "Assinaturas".into();
        let v = [
            l("agua", "2027-01-05", 9_630, Fluxo::Saida),
            l("energia", "2026-12-28", 31_820, Fluxo::Saida),
            aluguel,
            feito,
        ];
        let g = grupos(&v);
        let nomes: Vec<&str> = g.iter().map(|g| g.nome.as_str()).collect();
        assert_eq!(nomes, ["Lar", "Entradas", "Assinaturas"]);
        assert_eq!(g[0].abertas[0].nome, "energia");
        assert_eq!(g[0].subtotal(), "falta R$ 414,50");
        assert_eq!(g[1].subtotal(), "a receber R$ 350,00");
        assert_eq!(g[2].subtotal(), "tudo provado");
    }

    #[test]
    fn a_frase_da_ronda_diz_os_nomes_e_desde_quando() {
        let mut r = Ronda {
            achados: vec!["Música".into(), "Filmes".into()],
            quando: Some(d("2026-12-22")),
            agora: false,
            perguntas: 5,
        };
        assert_eq!(
            r.frase(d(HOJE)).as_deref(),
            Some("Desde ontem os vigias acharam 2 pagamentos: Música e Filmes.")
        );
        r.quando = Some(d("2026-12-19"));
        r.achados.truncate(1);
        assert_eq!(
            r.frase(d(HOJE)).as_deref(),
            Some("Desde 19/12 os vigias acharam 1 pagamento: Música.")
        );
        r.achados.clear();
        r.agora = true;
        assert!(r.frase(d(HOJE)).is_some_and(|f| f.starts_with("Nada novo")));
        assert_eq!(Ronda::default().frase(d(HOJE)), None);
    }

    #[test]
    fn a_luz_do_motor_vale_e_sem_motor_so_o_provado_acende() {
        let c = sbf_planejamento::Planejamento::controle(
            &crate::planejamento_ficticio::PlanejamentoFicticio::novo(d("2026-11-16")),
            &sbf_planejamento::Periodo::Ciclo(crate::planejamento_ficticio::ciclo_de(d(
                "2026-11-16",
            ))),
            sbf_planejamento::Filtro::Todos,
            None,
            d("2026-11-16"),
        )
        .expect("controle");
        let aberta = c
            .linhas
            .iter()
            .find(|o| o.conciliado.is_none())
            .expect("aberta");
        let cega = sbf_planejamento::Luzes {
            banco: LuzDaProva::Cega { dias: Some(8) },
            documento: LuzDaProva::Procurando,
        };
        let luzes = luzes_da_ocorrencia(aberta, Some(cega), true);
        assert_eq!(luzes.banco, Luz::Cega { dias: Some(8) });
        assert_eq!(luzes.documento, Luz::Procurando);
        let sem = luzes_da_ocorrencia(aberta, None, true);
        assert_eq!(sem.banco, Luz::SemVigia);
        assert_eq!(sem.documento, Luz::Achou);
    }
}
