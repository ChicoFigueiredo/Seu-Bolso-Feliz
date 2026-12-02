//! Procurar para trás (spec 18, D9 e F4-CA-07 e 08): os outros Pix do mesmo favorecido,
//! no histórico todo.
//!
//! A diferença para o [`crate::favorecido`] é de alcance: aquele só olha o período aberto e
//! parte de um padrão ativo; este varre **todos** os débitos do extrato que foram para o mesmo
//! CPF/CNPJ, sem limite de período, e não precisa de padrão nenhum.
//!
//! 1. **Resolve o favorecido localmente.** O CPF/CNPJ vem dos débitos já conciliados ao
//!    compromisso (ou de uma pista, o comprovante ligado: nome e documento mascarado).
//!    Quem chama (a Rita) nunca o vê: [`Achado`] traz o débito inteiro porque o resultado é
//!    local, e a camada que fala com o modelo tira o que for sensível.
//! 2. **Varre o extrato** atrás dos débitos desse documento, tira os que já estão
//!    conciliados ou propostos, e acha, para cada um, a ocorrência do compromisso pela
//!    competência ou pelo vencimento (folga de [`FOLGA_DE_DIAS`]).
//! 3. **Classifica**, por ocorrência, contra o que falta provar (previsto menos conciliado):
//!    - *exata*: um único débito com o valor, ou a soma exata dos débitos da competência
//!      (um só conjunto fecha o valor);
//!    - *ambígua*: mais de um candidato (dois Pix de valor igual, mais de um conjunto que
//!      fecha), valor que não fecha, ocorrência sem valor, ou débito que cabe em mais de uma
//!      ocorrência.
//!
//! Nada é gravado: só devolve. Um par que o usuário já desfez não volta.

use std::collections::{BTreeMap, BTreeSet};

use sbf_planejamento::conciliacao::normalizar;
use sbf_planejamento::{
    Alteracao, Centavos, Competencia, Data, EstadoDaOcorrencia, Filtro, FonteDeMovimentos,
    IdOcorrencia, MovimentoDoExtrato, Natureza, Ocorrencia, Periodo, Planejamento,
};

use crate::pix::{Conferencia, confere_documento, so_digitos};

/// A folga, em dias, em volta do vencimento, para um débito que cai fora do mês da
/// ocorrência. A mesma que o rascunho de padrão da Rita pede.
pub const FOLGA_DE_DIAS: i64 = 5;

/// Quantos débitos, no máximo, formam um conjunto que fecha o valor.
pub const MAXIMO_DE_DEBITOS: usize = 6;

/// Quantos débitos de uma ocorrência entram na busca do conjunto (os mais perto do
/// vencimento): limita o custo de combinar.
const CANDIDATOS_DA_COMBINACAO: usize = 20;

/// Por onde a busca começa: o extrato todo.
const INICIO_DOS_TEMPOS: Data = Data {
    ano: 2000,
    mes: 1,
    dia: 1,
};

/// O que o usuário (ou a Rita) pediu: o compromisso inteiro, ou uma ocorrência dele.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alvo {
    /// O id do compromisso (recorrente).
    Compromisso(String),
    /// Uma ocorrência: vale o compromisso dela.
    Ocorrencia(IdOcorrencia),
}

/// O que se sabe do favorecido por fora do planejamento: o comprovante ligado ou enviado.
/// Serve para achar o CPF inteiro quando ainda não há débito conciliado ao compromisso.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pista {
    /// O nome que o comprovante imprime.
    pub favorecido: Option<String>,
    /// O documento como o comprovante o imprime (`***.123.456-**`).
    pub documento_mascarado: Option<String>,
}

/// Um débito do histórico e a ocorrência do compromisso a que ele pertence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Achado {
    pub ocorrencia: IdOcorrencia,
    /// O nome do compromisso.
    pub nome: String,
    pub vencimento: Data,
    pub previsto: Option<Centavos>,
    /// O débito inteiro, com o CPF/CNPJ da contraparte: dado local, nunca para o modelo.
    pub movimento: MovimentoDoExtrato,
    /// Quantos débitos formam o conjunto que fecha o valor (1: o débito sozinho).
    pub debitos_do_conjunto: usize,
    /// Só nas ambíguas: por que não é exata.
    pub motivo: Option<String>,
    /// O valor do débito menos o que falta provar (só nas ambíguas com valor para comparar).
    pub diferenca: Option<Centavos>,
}

/// O que a busca achou.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResultadoParaTras {
    pub exatas: Vec<Achado>,
    pub ambiguas: Vec<Achado>,
    /// Débitos desse favorecido que já estão ligados ao compromisso, ou propostos e esperando
    /// o usuário: ficam fora das listas.
    pub ja_ligadas: usize,
}

impl ResultadoParaTras {
    /// Não achou nada para propor.
    #[must_use]
    pub fn vazio(&self) -> bool {
        self.exatas.is_empty() && self.ambiguas.is_empty()
    }
}

fn valor_do(m: &MovimentoDoExtrato) -> i64 {
    m.valor.0.abs()
}

fn documento_inteiro(m: &MovimentoDoExtrato) -> Option<String> {
    let d = so_digitos(m.contraparte_doc.as_deref()?);
    matches!(d.len(), 11 | 14).then_some(d)
}

fn erro_do_plano(e: &sbf_planejamento::ErroDoPlanejamento) -> String {
    e.to_string()
}

/// O compromisso do alvo.
fn compromisso_do(plan: &dyn Planejamento, alvo: &Alvo) -> Result<(String, String), String> {
    let id = match alvo {
        Alvo::Compromisso(id) => id.clone(),
        Alvo::Ocorrencia(o) => o.recorrente.clone(),
    };
    let r = plan
        .recorrente(&id)
        .map_err(|e| erro_do_plano(&e))?
        .ok_or("não achei esse compromisso")?;
    Ok((r.id, r.nome))
}

/// Os documentos (só dígitos) do favorecido do compromisso, resolvidos aqui dentro:
/// primeiro dos débitos já conciliados a ele, depois das pistas.
fn documentos_do_favorecido(
    plan: &dyn Planejamento,
    debitos: &[MovimentoDoExtrato],
    recorrente: &str,
    pistas: &[Pista],
) -> Result<BTreeSet<String>, String> {
    let por_id: BTreeMap<&str, &MovimentoDoExtrato> =
        debitos.iter().map(|m| (m.movimento.as_str(), m)).collect();
    let mut docs = BTreeSet::new();
    for c in plan
        .conciliacoes_do_compromisso(recorrente)
        .map_err(|e| erro_do_plano(&e))?
        .iter()
        .filter(|c| c.confirmada)
    {
        if let Some(d) = por_id
            .get(c.movimento.as_str())
            .and_then(|m| documento_inteiro(m))
        {
            docs.insert(d);
        }
    }
    for pista in pistas {
        let Some(mascarado) = pista.documento_mascarado.as_deref() else {
            continue;
        };
        let nome = pista.favorecido.as_deref().map(normalizar);
        let achados: BTreeSet<String> = debitos
            .iter()
            .filter(|m| {
                nome.as_deref().is_none_or(|n| {
                    m.contraparte.as_deref().is_some_and(|c| {
                        let c = normalizar(c);
                        !n.is_empty() && (c.contains(n) || n.contains(c.as_str()))
                    })
                })
            })
            .filter_map(|m| {
                let d = documento_inteiro(m)?;
                (confere_documento(mascarado, &d) == Conferencia::Bate).then_some(d)
            })
            .collect();
        // Mais de um documento serve ao mesmo comprovante: não se adivinha.
        if achados.len() == 1 {
            docs.extend(achados);
        }
    }
    Ok(docs)
}

/// Os documentos (só dígitos) do favorecido do compromisso, para quem precisa montar um padrão
/// com eles (o rascunho da Rita). Local: o chamador não os repassa ao modelo.
///
/// # Errors
/// O texto do erro do planejamento ("não achei esse compromisso").
pub fn documentos_do_compromisso(
    plan: &dyn Planejamento,
    fonte: &dyn FonteDeMovimentos,
    alvo: &Alvo,
    pistas: &[Pista],
    hoje: Data,
) -> Result<BTreeSet<String>, String> {
    let (id, _) = compromisso_do(plan, alvo)?;
    let debitos = debitos_do_historico(fonte, hoje);
    documentos_do_favorecido(plan, &debitos, &id, pistas)
}

fn debitos_do_historico(fonte: &dyn FonteDeMovimentos, hoje: Data) -> Vec<MovimentoDoExtrato> {
    let mut v: Vec<MovimentoDoExtrato> = fonte
        .movimentos(INICIO_DOS_TEMPOS, hoje.somar_dias(FOLGA_DE_DIAS))
        .into_iter()
        .filter(|m| m.valor.0 < 0)
        .collect();
    v.sort_by(|a, b| (a.data, &a.movimento).cmp(&(b.data, &b.movimento)));
    v
}

/// Procura para trás os outros Pix do favorecido do compromisso (ver o módulo). Sem pista.
///
/// # Errors
/// O texto do erro do planejamento.
pub fn procurar_para_tras(
    plan: &dyn Planejamento,
    fonte: &dyn FonteDeMovimentos,
    alvo: &Alvo,
    hoje: Data,
) -> Result<ResultadoParaTras, String> {
    procurar_para_tras_com_pistas(plan, fonte, alvo, &[], hoje)
}

/// Como [`procurar_para_tras`], com as pistas do comprovante para resolver o favorecido
/// quando ainda não há débito conciliado ao compromisso.
///
/// # Errors
/// O texto do erro do planejamento.
pub fn procurar_para_tras_com_pistas(
    plan: &dyn Planejamento,
    fonte: &dyn FonteDeMovimentos,
    alvo: &Alvo,
    pistas: &[Pista],
    hoje: Data,
) -> Result<ResultadoParaTras, String> {
    let (recorrente, nome) = compromisso_do(plan, alvo)?;
    let todos = debitos_do_historico(fonte, hoje);
    let docs = documentos_do_favorecido(plan, &todos, &recorrente, pistas)?;
    let mut resultado = ResultadoParaTras::default();
    if docs.is_empty() {
        return Ok(resultado);
    }

    // O que já está ligado ou esperando aprovação não volta.
    let propostos: BTreeSet<String> = plan
        .propostas(true)
        .map_err(|e| erro_do_plano(&e))?
        .into_iter()
        .filter_map(|p| match p.alteracao {
            Alteracao::Conciliar { conciliacao } => Some(conciliacao.movimento),
            _ => None,
        })
        .collect();
    let mut livres: Vec<MovimentoDoExtrato> = Vec::new();
    for m in todos
        .into_iter()
        .filter(|m| documento_inteiro(m).is_some_and(|d| docs.contains(&d)))
    {
        let ligados = plan
            .conciliacoes_do_movimento(&m.movimento)
            .map_err(|e| erro_do_plano(&e))?;
        if ligados
            .iter()
            .any(|c| c.ocorrencia.recorrente == recorrente)
            || propostos.contains(&m.movimento)
        {
            resultado.ja_ligadas += 1;
        } else if ligados.is_empty() {
            livres.push(m);
        }
        // Ligado a outro compromisso: não é daqui.
    }
    if livres.is_empty() {
        return Ok(resultado);
    }

    let ocorrencias = ocorrencias_do_compromisso(plan, &recorrente, &livres, hoje)?;
    // O débito vai para a ocorrência do mês em que caiu; fora do mês, a que vence perto.
    let mut por_ocorrencia: BTreeMap<IdOcorrencia, Vec<MovimentoDoExtrato>> = BTreeMap::new();
    for m in livres {
        let candidatas = ocorrencias_do_debito(&ocorrencias, m.data);
        match candidatas.as_slice() {
            [] => {}
            [uma] => por_ocorrencia.entry(uma.id.clone()).or_default().push(m),
            varias => {
                for o in varias {
                    if desfeita(plan, &o.id, &m)? {
                        continue;
                    }
                    resultado.ambiguas.push(achado(
                        o,
                        &nome,
                        m.clone(),
                        1,
                        Some("o débito cabe em mais de uma ocorrência do compromisso".to_owned()),
                        None,
                    ));
                }
            }
        }
    }
    for (id, pool) in por_ocorrencia {
        let Some(o) = ocorrencias.iter().find(|o| o.id == id) else {
            continue;
        };
        let mut pool_vivo = Vec::new();
        for m in pool {
            if !desfeita(plan, &o.id, &m)? {
                pool_vivo.push(m);
            }
        }
        classificar(o, &nome, pool_vivo, &mut resultado);
    }
    resultado.exatas.sort_by(|a, b| {
        (a.movimento.data, &a.movimento.movimento).cmp(&(b.movimento.data, &b.movimento.movimento))
    });
    resultado.ambiguas.sort_by(|a, b| {
        (a.movimento.data, &a.movimento.movimento).cmp(&(b.movimento.data, &b.movimento.movimento))
    });
    Ok(resultado)
}

fn desfeita(
    plan: &dyn Planejamento,
    ocorrencia: &IdOcorrencia,
    m: &MovimentoDoExtrato,
) -> Result<bool, String> {
    plan.conciliacao_desfeita(ocorrencia, &m.movimento)
        .map_err(|e| erro_do_plano(&e))
}

fn achado(
    o: &Ocorrencia,
    nome: &str,
    movimento: MovimentoDoExtrato,
    debitos_do_conjunto: usize,
    motivo: Option<String>,
    diferenca: Option<Centavos>,
) -> Achado {
    Achado {
        ocorrencia: o.id.clone(),
        nome: nome.to_owned(),
        vencimento: o.vencimento,
        previsto: o.previsto,
        movimento,
        debitos_do_conjunto,
        motivo,
        diferenca,
    }
}

/// As ocorrências de saída do compromisso, dos meses em que há débito a explicar (e o mês
/// de cada lado), sem as pausadas, canceladas ou dispensadas.
fn ocorrencias_do_compromisso(
    plan: &dyn Planejamento,
    recorrente: &str,
    debitos: &[MovimentoDoExtrato],
    hoje: Data,
) -> Result<Vec<Ocorrencia>, String> {
    let (Some(primeiro), Some(ultimo)) = (
        debitos.iter().map(|m| m.data).min(),
        debitos.iter().map(|m| m.data).max(),
    ) else {
        return Ok(Vec::new());
    };
    let mut c = Competencia::de_data(primeiro).somar_meses(-1);
    let fim = Competencia::de_data(ultimo).somar_meses(1);
    let mut saida: Vec<Ocorrencia> = Vec::new();
    while c <= fim {
        let controle = plan
            .controle(&Periodo::MesCivil(c), Filtro::Todos, None, hoje)
            .map_err(|e| erro_do_plano(&e))?;
        for o in controle
            .linhas
            .into_iter()
            .chain(controle.atrasadas_de_antes)
        {
            if o.id.recorrente == recorrente
                && matches!(o.natureza, Natureza::Saida)
                && !o.suprimida()
                && o.estado != EstadoDaOcorrencia::Dispensada
                && !saida.iter().any(|x| x.id == o.id)
            {
                saida.push(o);
            }
        }
        c = c.somar_meses(1);
    }
    Ok(saida)
}

/// A(s) ocorrência(s) a que o débito de `data` pertence: as do mês em que caiu; senão a(s)
/// que vence(m) mais perto, até [`FOLGA_DE_DIAS`] dias.
fn ocorrencias_do_debito(ocorrencias: &[Ocorrencia], data: Data) -> Vec<&Ocorrencia> {
    let do_mes: Vec<&Ocorrencia> = ocorrencias
        .iter()
        .filter(|o| data >= o.id.competencia.dia(1) && data <= o.id.competencia.dia(31))
        .collect();
    if !do_mes.is_empty() {
        return do_mes;
    }
    let perto = |o: &&Ocorrencia| data.dias_ate(o.vencimento).abs();
    let Some(menor) = ocorrencias
        .iter()
        .map(|o| perto(&o))
        .filter(|d| *d <= FOLGA_DE_DIAS)
        .min()
    else {
        return Vec::new();
    };
    ocorrencias.iter().filter(|o| perto(o) == menor).collect()
}

/// Separa o pool de uma ocorrência em exatas e ambíguas, contra o que falta provar.
fn classificar(
    o: &Ocorrencia,
    nome: &str,
    pool: Vec<MovimentoDoExtrato>,
    r: &mut ResultadoParaTras,
) {
    if pool.is_empty() {
        return;
    }
    let Some(previsto) = o.previsto.map(|p| p.0.abs()).filter(|p| *p > 0) else {
        for m in pool {
            r.ambiguas.push(achado(
                o,
                nome,
                m,
                1,
                Some("a ocorrência não tem valor previsto para comparar".to_owned()),
                None,
            ));
        }
        return;
    };
    let falta = previsto - o.conciliado.map_or(0, |c| c.0.abs());
    if falta <= 0 {
        // Já provada pelo banco: o que sobra no mês não é desta ocorrência.
        return;
    }
    let divergente = |m: &MovimentoDoExtrato, motivo: &str| {
        achado(
            o,
            nome,
            m.clone(),
            1,
            Some(motivo.to_owned()),
            Some(Centavos(valor_do(m) - falta)),
        )
    };

    // Do mais perto ao mais longe do vencimento, para o corte do custo ser justo.
    let mut ordem: Vec<usize> = (0..pool.len()).collect();
    ordem.sort_by_key(|i| (pool[*i].data.dias_ate(o.vencimento).abs(), *i));
    let busca: Vec<usize> = ordem
        .iter()
        .copied()
        .take(CANDIDATOS_DA_COMBINACAO)
        .collect();

    for tamanho in 1..=MAXIMO_DE_DEBITOS.min(busca.len()) {
        let mut conjuntos: Vec<Vec<usize>> = Vec::new();
        combinar(&busca, tamanho, &mut Vec::new(), 0, &mut |c| {
            if c.iter().map(|i| valor_do(&pool[*i])).sum::<i64>() == falta {
                conjuntos.push(c.to_vec());
            }
        });
        match conjuntos.len() {
            0 => {}
            1 => {
                let mut indices = conjuntos.remove(0);
                indices.sort_unstable();
                for i in indices {
                    r.exatas
                        .push(achado(o, nome, pool[i].clone(), tamanho, None, None));
                }
                return;
            }
            _ => {
                let motivo = if tamanho == 1 {
                    "mais de um Pix com o mesmo valor: escolha qual"
                } else {
                    "mais de um conjunto de Pix fecha o valor: escolha quais"
                };
                let citados: BTreeSet<usize> = conjuntos.into_iter().flatten().collect();
                for i in citados {
                    r.ambiguas.push(divergente(&pool[i], motivo));
                }
                return;
            }
        }
    }
    // Sobra o conjunto que passa de seis débitos: todos juntos fecham?
    if pool.len() > MAXIMO_DE_DEBITOS && pool.iter().map(valor_do).sum::<i64>() == falta {
        for m in &pool {
            r.exatas
                .push(achado(o, nome, m.clone(), pool.len(), None, None));
        }
        return;
    }
    for m in &pool {
        r.ambiguas
            .push(divergente(m, "o valor não fecha com o que falta provar"));
    }
}

/// Todas as combinações de `tamanho` elementos de `itens`.
fn combinar(
    itens: &[usize],
    tamanho: usize,
    atual: &mut Vec<usize>,
    de: usize,
    ao_achar: &mut dyn FnMut(&[usize]),
) {
    if atual.len() == tamanho {
        ao_achar(atual);
        return;
    }
    for i in de..itens.len() {
        if itens.len() - i < tamanho - atual.len() {
            break;
        }
        atual.push(itens[i]);
        combinar(itens, tamanho, atual, i + 1, ao_achar);
        atual.pop();
    }
}
